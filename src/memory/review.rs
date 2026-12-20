//! 权威数据由用户在块外提供。正文和 MEMORY.md 都不能授予访问或同步权限。
use super::*;
use serde_json::Value;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Snapshot {
    pub key: String,
    pub version: String,
    pub evidence: String,
    #[serde(default)]
    pub fields: std::collections::BTreeMap<String, String>,
    pub candidate: Option<String>,
    pub review_task: Option<TaskId>,
    pub entry_version: Option<String>,
    #[serde(default)]
    pub verified: bool,
}
pub(crate) struct Evidence {
    pub snapshot: Snapshot,
    pub fingerprint: String,
    pub updates: Option<Value>,
    pub matched_fields: bool,
}
impl Memory {
    pub(crate) fn review_binding(&self, team: &TeamId, block: &str) -> Result<String> {
        let m = self.mount(team, block)?;
        let policy = self
            .config
            .as_ref()
            .and_then(|h| h.current().global.memory.blocks.get(block).cloned());
        Ok(git_source::digest(serde_json::to_vec(&(
            block, m.binding, m.path, policy,
        ))?))
    }

    pub(crate) async fn review_evidence(
        &self,
        team: &TeamId,
        block: &str,
        doc: &Value,
    ) -> Result<Evidence> {
        let m = self.mount(team, block)?;
        let policy = self
            .config
            .as_ref()
            .and_then(|h| h.current().global.memory.blocks.get(block).cloned())
            .ok_or_else(|| Error::InvalidState("该块没有登记独立依据，须由用户确认".into()))?;
        let base = policy
            .authority
            .as_deref()
            .map(Path::new)
            .ok_or_else(|| Error::InvalidState("未登记权威来源".into()))?;
        let key = doc["key"]
            .as_str()
            .ok_or_else(|| Error::InvalidParams("缺少条目键".into()))?;
        check_target(&m.path, key, false)?;
        let mut path = base.to_path_buf();
        let name = key
            .strip_suffix(".md")
            .ok_or_else(|| Error::InvalidParams("无法映射条目键".into()))?;
        for part in format!("{name}.json").split('/') {
            valid_component(part)?;
            path.push(part);
            if path.is_symlink() {
                return Err(Error::Denied("来源包含符号链接".into()));
            }
        }
        let missing = || Error::InvalidState("未找到对应原始依据或无权读取".into());
        let meta = path.metadata().map_err(|_| missing())?;
        if !meta.is_file()
            || meta.len() > 256 * 1024
            || base.is_symlink()
            || !path.canonicalize()?.starts_with(base.canonicalize()?)
            || path.canonicalize()?.starts_with(m.path.canonicalize()?)
        {
            return Err(Error::Denied(
                "依据须为块外独立的普通文件，最大 256 KiB".into(),
            ));
        }
        let raw = std::fs::read_to_string(path).map_err(|_| missing())?;
        if !crate::records::trace::scan_secrets(&raw).is_empty() {
            return Err(Error::Denied("依据可能包含密钥".into()));
        }
        let snapshot: Snapshot = serde_json::from_str(&raw)
            .map_err(|_| Error::InvalidState("来源快照格式无效".into()))?;
        if snapshot.key != name
            || snapshot.evidence.trim().is_empty()
            || snapshot.version.trim().is_empty()
            || snapshot
                .fields
                .values()
                .any(|v| v.is_empty() || v.len() > 512 || v.chars().any(char::is_control))
        {
            return Err(Error::InvalidState("依据的条目键、版本或字段无效".into()));
        }
        if let Some(source) = &m.binding {
            let state = source.state(&self.dirs)?;
            if state.error.is_some()
                || state.synced.is_none()
                || tokio::time::timeout(
                    std::time::Duration::from_secs(30),
                    source.remote_head(&m.path),
                )
                .await
                .map_err(|_| Error::InvalidState("核对远端超时".into()))??
                    != state.remote
            {
                return Err(Error::InvalidState(
                    "远端不可用或版本已变化，请先同步核对".into(),
                ));
            }
        }
        let mut fields = doc["metadata"]["authority"].clone();
        let mut changed = false;
        for k in &policy.sync_fields {
            if let Some(value) = snapshot.fields.get(k) {
                if !matches!(k.as_str(), "status" | "fix_version")
                    || !m.writable()
                    || (!fields.is_null() && !fields.is_object())
                    || (!fields[k].is_null() && !fields[k].is_string())
                {
                    return Err(Error::Denied("授权或字段边界发生变化".into()));
                }
                if fields[k] != *value {
                    fields[k] = json!(value);
                    changed = true
                }
            }
        }
        let fingerprint = git_source::digest(serde_json::to_vec(&(&snapshot, &doc["version"]))?);
        let matched_fields = !changed
            && policy
                .sync_fields
                .iter()
                .any(|name| snapshot.fields.contains_key(name));
        Ok(Evidence {
            snapshot,
            fingerprint,
            updates: changed.then_some(fields),
            matched_fields,
        })
    }
}
