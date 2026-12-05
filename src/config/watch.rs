//! 启动及手动重载时发布完整配置快照。全局加载失败保留上一代。

use super::{Config, TeamEntry};
use crate::error::Result;
use crate::ids::TeamId;
use crate::paths::Dirs;
use serde::Serialize;
use std::sync::{Arc, RwLock};
use tokio::sync::watch;

#[derive(Clone, Debug, Serialize)]
pub struct ReloadOutcome {
    pub generation: u64,
    pub ok: bool,
    pub broken_teams: Vec<BrokenTeam>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct BrokenTeam {
    pub team: TeamId,
    pub errors: Vec<String>,
}

#[derive(Clone)]
pub struct ConfigHandle {
    dirs: Dirs,
    current: Arc<RwLock<Arc<Config>>>,
    changed: watch::Sender<u64>,
}

impl ConfigHandle {
    pub fn load(dirs: Dirs) -> Result<Self> {
        let config = Config::load(&dirs, true)?;
        let (changed, _) = watch::channel(0);
        Ok(Self {
            dirs,
            current: Arc::new(RwLock::new(Arc::new(config))),
            changed,
        })
    }

    /// 测试用:直接给一份配置,不监视文件。
    pub fn fixed(dirs: Dirs, config: Config) -> Self {
        let (changed, _) = watch::channel(0);
        Self {
            dirs,
            current: Arc::new(RwLock::new(Arc::new(config))),
            changed,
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

    pub fn reload(&self) -> Result<ReloadOutcome> {
        let outcome = self.reload_report();
        match &outcome.error {
            Some(message) => Err(crate::error::Error::Config(message.clone())),
            None => Ok(outcome),
        }
    }

    pub(crate) fn reload_report(&self) -> ReloadOutcome {
        let loaded = Config::load(&self.dirs, true);
        let mut current = self
            .current
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let error = match loaded {
            Ok(config) => {
                *current = Arc::new(config);
                self.changed.send_modify(|generation| *generation += 1);
                None
            }
            Err(error) => Some(error.to_string()),
        };
        let broken_teams = current
            .teams
            .iter()
            .filter_map(|(team, entry)| match entry {
                TeamEntry::Broken { errors } => Some(BrokenTeam {
                    team: team.clone(),
                    errors: errors.clone(),
                }),
                _ => None,
            })
            .collect();
        ReloadOutcome {
            generation: *self.changed.borrow(),
            ok: error.is_none(),
            error,
            broken_teams,
        }
    }
}
