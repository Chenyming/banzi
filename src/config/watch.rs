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
    pub restart_required: Vec<String>,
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
    boot_gateway: Arc<GatewayBinding>,
}

#[derive(Debug, Clone)]
struct GatewayBinding {
    listen: String,
    socket: String,
}

impl ConfigHandle {
    pub fn load(dirs: Dirs) -> Result<Self> {
        let config = Config::load(&dirs, true)?;
        Ok(Self::fixed(dirs, config))
    }

    /// 使用已经加载的配置创建首个快照。
    pub fn fixed(dirs: Dirs, config: Config) -> Self {
        let (changed, _) = watch::channel(0);
        let boot_gateway = GatewayBinding {
            listen: config.global.gateway.listen.clone(),
            socket: config.global.gateway.socket.clone(),
        };
        Self {
            dirs,
            current: Arc::new(RwLock::new(Arc::new(config))),
            changed,
            boot_gateway: Arc::new(boot_gateway),
        }
    }

    pub fn dirs(&self) -> Dirs {
        self.dirs.clone()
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
        let outcome = self.publish(Config::load(&self.dirs, true));
        match &outcome.error {
            Some(message) => Err(crate::error::Error::Config(message.clone())),
            None => Ok(outcome),
        }
    }

    /// daemon 接线期间校验保存的运行记录，首个可见快照仍为第 0 代。
    pub(crate) fn check_initial(&self, check: impl FnOnce(&mut Config)) {
        let mut current = self
            .current
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        check(Arc::make_mut(&mut current));
    }

    pub(crate) fn publish(&self, loaded: Result<Config>) -> ReloadOutcome {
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
        let restart_required = [
            (
                "gateway.listen",
                current.global.gateway.listen.as_str(),
                self.boot_gateway.listen.as_str(),
            ),
            (
                "gateway.socket",
                current.global.gateway.socket.as_str(),
                self.boot_gateway.socket.as_str(),
            ),
        ]
        .into_iter()
        .filter(|(_, current, boot)| current != boot)
        .map(|(field, _, _)| field.to_string())
        .collect();
        ReloadOutcome {
            generation: *self.changed.borrow(),
            ok: error.is_none(),
            error,
            broken_teams,
            restart_required,
        }
    }
}
