//! 配置热加载(R-TEAM-1、R-TEAM-7;方案 3.3)。
//!
//! 其他模块通过 [`ConfigHandle::current`] 取当前快照,不缓存跨越 await 的引用。
//! 热加载规则:
//! - 只影响新的分派和工具请求,运行中的会话不受影响;
//! - agent 定义或成员的进程级设置(引用的定义、cache_env、技能链接)变化时,该成员的实例在空闲时重启:
//!   由 `host` 订阅 [`ConfigHandle::subscribe`],比较新旧快照后给实例打“空闲时重启”标记;
//! - 新配置的全局部分出错时保留旧快照并记录事件;单个项目组出错只把它标红。

use super::Config;
use crate::error::Result;
use crate::paths::Dirs;
use std::sync::{Arc, RwLock};
use tokio::sync::watch;

#[derive(Clone, Debug)]
pub struct ReloadOutcome {
    pub generation: u64,
    pub error: Option<String>,
}

#[derive(Clone)]
pub struct ConfigHandle {
    dirs: Dirs,
    current: Arc<RwLock<Arc<Config>>>,
    changed: watch::Sender<u64>,
    outcomes: tokio::sync::broadcast::Sender<ReloadOutcome>,
}

impl ConfigHandle {
    pub fn load(dirs: Dirs) -> Result<Self> {
        let config = Config::load(&dirs, true)?;
        let (changed, _) = watch::channel(0);
        Ok(Self {
            dirs,
            current: Arc::new(RwLock::new(Arc::new(config))),
            changed,
            outcomes: tokio::sync::broadcast::channel(64).0,
        })
    }

    /// 测试用:直接给一份配置,不监视文件。
    pub fn fixed(dirs: Dirs, config: Config) -> Self {
        let (changed, _) = watch::channel(0);
        Self {
            dirs,
            current: Arc::new(RwLock::new(Arc::new(config))),
            changed,
            outcomes: tokio::sync::broadcast::channel(64).0,
        }
    }

    pub fn current(&self) -> Arc<Config> {
        self.current
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// 配置代数;每次成功重载加一。
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    pub fn subscribe_outcomes(&self) -> tokio::sync::broadcast::Receiver<ReloadOutcome> {
        self.outcomes.subscribe()
    }

    /// 重新读取文件并替换快照。失败时保留旧快照。
    pub fn reload(&self) -> Result<()> {
        let config = match Config::load(&self.dirs, true) {
            Ok(config) => config,
            Err(error) => {
                let _ = self.outcomes.send(ReloadOutcome {
                    generation: *self.changed.borrow(),
                    error: Some(error.to_string()),
                });
                return Err(error);
            }
        };
        *self
            .current
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Arc::new(config);
        self.changed.send_modify(|generation| *generation += 1);
        let _ = self.outcomes.send(ReloadOutcome {
            generation: *self.changed.borrow(),
            error: None,
        });
        Ok(())
    }

    /// 监视配置目录,变化后去抖(约 500ms)再 [`Self::reload`]。
    ///
    /// 内容指纹覆盖 TOML、Markdown 和 JSON;加载结果由 daemon 交给编排层记录。
    pub async fn watch(self) -> Result<()> {
        let mut previous = fingerprint(&self.dirs.config)?;
        let mut interval = tokio::time::interval(std::time::Duration::from_millis(500));
        loop {
            interval.tick().await;
            match fingerprint(&self.dirs.config) {
                Ok(next) if next != previous => {
                    previous = next;
                    if let Err(error) = self.reload() {
                        tracing::error!(%error,"配置重载失败,保留旧快照");
                    }
                }
                Err(error) => tracing::warn!(%error,"配置目录读取失败"),
                _ => {}
            }
        }
    }
}

fn fingerprint(path: &std::path::Path) -> Result<u64> {
    use std::hash::{Hash, Hasher};
    fn visit(path: &std::path::Path, hash: &mut std::hash::DefaultHasher) -> Result<()> {
        if path.is_dir() {
            let mut entries = std::fs::read_dir(path)?.collect::<std::io::Result<Vec<_>>>()?;
            entries.sort_by_key(|e| e.path());
            for entry in entries {
                if !entry.file_type()?.is_symlink() {
                    visit(&entry.path(), hash)?;
                }
            }
        } else if matches!(
            path.extension().and_then(|s| s.to_str()),
            Some("toml" | "md" | "json")
        ) {
            path.hash(hash);
            std::fs::read(path)?.hash(hash);
        }
        Ok(())
    }
    let mut hash = std::hash::DefaultHasher::new();
    visit(path, &mut hash)?;
    Ok(hash.finish())
}
