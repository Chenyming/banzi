//! R-MEM-6 只从本次可见的正式条目生成检索与双向关联，避免跨组复用反链计数。
use super::*;
use std::time::SystemTime;

#[derive(Default, Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct Browse {
    pub query: String,
    pub tags: Vec<String>,
    pub block: Option<String>,
    pub prefix: Option<String>,
    pub cursor: Option<usize>,
    pub limit: Option<usize>,
    pub banzi_archived: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Link {
    pub block: String,
    pub key: String,
    pub title: String,
    pub banzi_archived: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchHit {
    pub tags: Vec<String>,
    pub scope: Option<String>,
    pub key: String,
    pub branch: Option<String>,
    pub commit: Option<String>,
    pub updated_at: String,
    pub block: String,
    pub layer: Option<Layer>,
    pub path: String,
    pub title: String,
    pub snippet: String,
    pub entry_version: Option<String>,
    pub banzi_archived: bool,
    pub too_large: bool,
    pub links: Vec<Link>,
    pub backlinks: Vec<Link>,
}

pub(super) struct Entry {
    pub target: Reference,
    pub title: String,
    pub aliases: Vec<String>,
    pub tags: Vec<String>,
    pub text: String,
    pub version: String,
    pub archived: bool,
    pub too_large: bool,
    pub commit: Option<String>,
    pub links: Vec<Link>,
    pub backlinks: Vec<Link>,
    pub order: usize,
    pub modified: SystemTime,
    scope: Option<String>,
    branch: Option<String>,
    layer: Option<Layer>,
}
fn list(meta: &Value, field: &str) -> Vec<String> {
    if let Some(single) = meta[field].as_str() {
        return vec![single.to_owned()];
    }
    meta[field]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| s.as_str().map(String::from))
        .collect()
}
impl Entry {
    pub(super) fn new(
        m: &Mount,
        order: usize,
        key: String,
        text: Option<String>,
        commit: Option<String>,
        modified: SystemTime,
    ) -> Result<Self> {
        let too_large = text.is_none();
        let text = text.unwrap_or_default();
        let (yaml, body) = markdown_parts(&text);
        let meta = yaml
            .and_then(|s| serde_yaml_ng::from_str::<Value>(s).ok())
            .unwrap_or_default();
        let version = if too_large {
            String::new()
        } else {
            m.entry_version(&key, &text)?
        };
        let mut aliases = list(&meta, "aliases");
        aliases.extend(list(&meta, "alias"));
        let title = if too_large {
            key.clone()
        } else {
            entry_title(Some(&meta), body)
        };
        Ok(Self {
            title,
            version,
            too_large,
            aliases,
            order,
            modified,
            target: Reference::new(&m.name, &key)?,
            text,
            commit,
            archived: meta["banzi_archived"] == true,
            links: vec![],
            backlinks: vec![],
            tags: list(&meta, "tags"),
            scope: meta["scope"]
                .as_str()
                .or_else(|| meta["last_revision"]["scope"].as_str())
                .map(String::from),
            layer: m.layer,
            branch: m.branch.clone(),
        })
    }
    fn link(&self) -> Link {
        Link {
            block: self.target.block.clone(),
            key: self.target.key.clone(),
            title: self.title.clone(),
            banzi_archived: self.archived,
        }
    }
    fn hit(&self, terms: &[String]) -> SearchHit {
        let key = self.target.key.clone();
        let (yaml, body) = markdown_parts(&self.text);
        let preview = if yaml
            .and_then(|s| serde_yaml_ng::from_str::<Value>(s).ok())
            .is_some_and(|v| v.is_object())
        {
            body
        } else {
            &self.text
        };
        SearchHit {
            block: self.target.block.clone(),
            key: key.clone(),
            path: key.clone(),
            title: self.title.clone(),
            tags: self.tags.clone(),
            scope: self.scope.clone(),
            branch: self.branch.clone(),
            commit: self.commit.clone(),
            layer: self.layer,
            updated_at: chrono::DateTime::<chrono::Utc>::from(self.modified).to_rfc3339(),
            snippet: search_snippet(terms, &key, &self.text, preview).unwrap_or_default(),
            entry_version: (!self.too_large).then(|| self.version.clone()),
            banzi_archived: self.archived,
            too_large: self.too_large,
            links: self.links.clone(),
            backlinks: self.backlinks.clone(),
        }
    }
    pub(super) fn rank(&self, term: &str) -> Option<u8> {
        let key = self.target.key.to_lowercase();
        let stem = key.strip_suffix(".md").unwrap_or(&key);
        let file = stem.rsplit('/').next().unwrap_or(stem);
        if [key.as_str(), stem, file].contains(&term) || format!("{file}.md") == term {
            Some(0)
        } else if self.title.to_lowercase().contains(term)
            || self.aliases.iter().any(|a| a.to_lowercase().contains(term))
        {
            Some(1)
        } else if self.tags.iter().any(|s| s.to_lowercase().contains(term)) {
            Some(2)
        } else if key.contains(term) {
            Some(3)
        } else if self.text.to_lowercase().contains(term) {
            Some(4)
        } else {
            None
        }
    }
}

struct Ranked {
    entries: Vec<Entry>,
    terms: Vec<String>,
    counts: BTreeMap<String, usize>,
    incomplete: Vec<String>,
}

impl Ranked {
    // 排序和总数仍基于全部命中，摘要和关联只为真正返回的这一页生成。
    fn page(&self, offset: usize, limit: usize) -> Vec<SearchHit> {
        self.entries
            .iter()
            .skip(offset)
            .take(limit)
            .map(|e| e.hit(&self.terms))
            .collect()
    }
}

impl Memory {
    pub(super) async fn catalog(&self, team: &TeamId) -> Result<Vec<Entry>> {
        self.scan_catalog(team).await.map(|(entries, _)| entries)
    }

    async fn scan_catalog(&self, team: &TeamId) -> Result<(Vec<Entry>, Vec<String>)> {
        let mut entries = vec![];
        let mut incomplete = vec![];
        let hidden = self.unsettled()?;
        for (order, mount) in self.mounts(team)?.into_iter().enumerate() {
            let m = &mount;
            if m.tasks() {
                for record in self.task_records(team)? {
                    let mut e = Entry::new(
                        m,
                        order,
                        record.path,
                        Some(record.text),
                        None,
                        record.updated,
                    )?;
                    e.title = record.title;
                    e.scope = Some(team.to_string());
                    entries.push(e);
                }
                continue;
            }
            let _lock = self.mount_guard(m).await;
            if self.verify_mount(team, m).is_err() {
                incomplete.push(m.name.clone());
                continue;
            }
            let Ok(commit) = m.version(&self.dirs).await else {
                incomplete.push(m.name.clone());
                continue;
            };
            let (paths, mut partial) = m.paths();
            for key in paths {
                let Ok(path) = m.path_for(&key, false) else {
                    continue;
                };
                let Ok(meta) = path.symlink_metadata() else {
                    partial = true;
                    continue;
                };
                if !meta.is_file() || hidden.contains(&path) {
                    continue;
                }
                let text = if meta.len() > MAX_ENTRY as u64 {
                    None
                } else {
                    let Ok(Some(text)) = self.published_text(&path, &hidden) else {
                        partial = true;
                        continue;
                    };
                    if blocks::empty_index(&key, &text) {
                        continue;
                    }
                    Some(text)
                };
                if let Ok(e) = Entry::new(
                    m,
                    order,
                    key,
                    text,
                    commit.clone(),
                    meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                ) {
                    entries.push(e);
                } else {
                    partial = true;
                }
            }
            if partial {
                incomplete.push(m.name.clone());
            }
        }
        let lookup: BTreeMap<_, _> = entries
            .iter()
            .enumerate()
            .filter(|(_, e)| !e.too_large)
            .map(|(i, e)| (e.target.clone(), i))
            .collect();
        for i in 0..entries.len() {
            let mut seen = std::collections::BTreeSet::new();
            // 自动导航中的标题可能带有正文引用，不能把它当成用户另外添加的一条入链。
            let text = if entries[i].target.key == "_index.md" {
                std::borrow::Cow::Owned(
                    entries[i]
                        .text
                        .split_inclusive('\n')
                        .filter(|line| !(line.starts_with("- [[") && line.contains("]]:")))
                        .collect::<String>(),
                )
            } else {
                std::borrow::Cow::Borrowed(entries[i].text.as_str())
            };
            let mentions = reference::parse(&text);
            for mention in mentions {
                let Some(j) = mention.target.and_then(|r| lookup.get(&r).copied()) else {
                    continue;
                };
                if !seen.insert(j) {
                    continue;
                }
                let source = entries[i].link();
                let target = entries[j].link();
                entries[i].links.push(target);
                if !entries[i].archived {
                    entries[j].backlinks.push(source);
                }
            }
        }
        Ok((entries, incomplete))
    }
    pub async fn browse(&self, team: &TeamId, p: &Browse) -> Result<Value> {
        let limit = p.limit.unwrap_or(50).min(50);
        if limit == 0 {
            return Err(Error::InvalidParams("limit 须大于零".into()));
        }
        let offset = p.cursor.unwrap_or_default();
        let mut ranked = self.ranked(team, p).await?;
        // 根说明在块详情独立展示。需要按文件名或正文查阅时仍可检索和显式引用。
        if p.query.trim().is_empty() && p.tags.is_empty() && p.prefix.is_none() && !p.banzi_archived
        {
            ranked.entries.retain(|e| e.target.key != "MEMORY.md");
        }
        let total = ranked.entries.len();
        let end = offset.saturating_add(limit).min(total);
        let items = ranked.page(offset, limit);
        Ok(
            json!({"items":items,"total":total,"counts":ranked.counts,"incomplete":ranked.incomplete,"next_cursor":(end<total).then_some(end)}),
        )
    }
    pub async fn search(&self, team: &TeamId, query: &str) -> Result<Vec<SearchHit>> {
        self.search_blocks(team, query, None, &[]).await
    }
    pub async fn search_blocks(
        &self,
        team: &TeamId,
        query: &str,
        block: Option<&str>,
        tags: &[String],
    ) -> Result<Vec<SearchHit>> {
        let ranked = self
            .ranked(
                team,
                &Browse {
                    query: query.into(),
                    block: block.map(String::from),
                    tags: tags.to_vec(),
                    ..Default::default()
                },
            )
            .await?;
        Ok(ranked.page(0, 50))
    }
    pub(crate) async fn find_entries(&self, team: &TeamId, p: &Browse) -> Result<Vec<SearchHit>> {
        self.ranked(team, p)
            .await
            .map(|ranked| ranked.page(0, ranked.entries.len()))
    }
    async fn ranked(&self, team: &TeamId, p: &Browse) -> Result<Ranked> {
        if let Some(block) = &p.block {
            self.mount(team, block)?;
        }
        let prefix = p.prefix.as_deref().unwrap_or_default();
        if !prefix.is_empty() {
            Reference::new("global", prefix)?;
        }
        let (terms, tags) = search_filters(&p.query, &p.tags);
        let mut hits = vec![];
        let mut counts = BTreeMap::new();
        let (entries, incomplete) = self.scan_catalog(team).await?;
        for e in entries {
            if !e.archived && e.target.key != "MEMORY.md" {
                *counts.entry(e.target.block.clone()).or_default() += 1;
            }
            if p.block.as_ref().is_some_and(|b| *b != e.target.block)
                || !e.target.key.starts_with(prefix)
                || e.archived != p.banzi_archived
                || e.too_large && !(terms.is_empty() && tags.is_empty())
                || !tags.iter().all(|t| e.tags.contains(t))
            {
                continue;
            }
            if let Some(rank) = terms
                .iter()
                .map(|t| e.rank(t))
                .try_fold(0u8, |a, b| Some(a.max(b?)))
            {
                hits.push((rank, e));
            }
        }
        hits.sort_by(|(ra, a), (rb, b)| {
            (if terms.is_empty() {
                b.modified.cmp(&a.modified)
            } else {
                ra.cmp(rb)
            })
            .then(a.order.cmp(&b.order))
            .then(a.target.key.cmp(&b.target.key))
        });
        Ok(Ranked {
            entries: hits.into_iter().map(|(_, e)| e).collect(),
            terms,
            counts,
            incomplete,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn version_uses_exact_bytes_and_ordered_binding() {
        let mut m = Mount {
            binding: Some(Binding {
                url: "/repo".into(),
                branch: "dev".into(),
            }),
            allow_write: true,
            branch: None,
            name: "a".into(),
            layer: None,
            path: "a".into(),
            index: true,
            description: String::new(),
        };
        let v = m.entry_version("x.md", "Y\r\n").unwrap();
        assert_eq!(
            v,
            git_source::digest(r#"["a",{"url":"/repo","branch":"dev"},"x.md","Y\r\n"]"#)
        );
        assert_ne!(v, m.entry_version("x.md", "Y\n").unwrap());
        assert_ne!(v, m.entry_version("b.md", "Y\r\n").unwrap());
        m.binding.as_mut().unwrap().branch = "test".into();
        assert_ne!(v, m.entry_version("x.md", "Y\r\n").unwrap());
    }
}
