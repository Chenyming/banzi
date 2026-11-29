//! 设备注册:先校验对外地址,再生成只能返回一次的令牌。
use super::*;
use crate::config::GatewayConfig;
use crate::error::Error;

impl Orchestrator {
    pub fn add_device(
        &self,
        caller: Caller,
        name: &str,
        url: Option<&str>,
    ) -> Result<(String, String)> {
        Self::require_me(&caller)?;
        let config = self.config.current();
        let url = url
            .or(config.global.gateway.public_url.as_deref())
            .ok_or_else(|| {
                Error::InvalidParams(
                    "请配置 gateway.public_url 或传入 --url,用于生成设备连接链接".into(),
                )
            })?;
        let url = GatewayConfig::connection_url(url)?;
        let mut link = reqwest::Url::parse("banzi://add").map_err(|e| Error::Other(e.into()))?;
        let token = self.store.add_device(name)?;
        link.query_pairs_mut()
            .append_pair("url", url.as_str())
            .append_pair("token", &token);
        Ok((token, link.into()))
    }
}
