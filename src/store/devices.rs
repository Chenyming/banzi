//! 设备令牌和持久服务器身份;只保存 SHA-256 摘要。
use super::Store;
use crate::error::{Error, Result};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceRow {
    pub name: String,
    pub created_at: String,
    pub last_seen: Option<String>,
    pub revoked: bool,
}

pub fn random_token() -> Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| Error::Other(anyhow::anyhow!("生成令牌失败:{e}")))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}
pub fn token_hash(token: &str) -> String {
    format!("{:x}", Sha256::digest(token.as_bytes()))
}
pub fn matches_token(hash: &str, token: &str) -> bool {
    bool::from(hash.as_bytes().ct_eq(token_hash(token).as_bytes()))
}
impl Store {
    pub fn add_device(&self, name: &str) -> Result<String> {
        if name.trim().is_empty() {
            return Err(Error::InvalidParams("设备名称不能为空".into()));
        }
        let conn = self.conn();
        if conn
            .query_row("SELECT 1 FROM devices WHERE name=?1", [name], |r| {
                r.get::<_, i32>(0)
            })
            .optional()?
            .is_some()
        {
            return Err(Error::InvalidState("设备名已存在".into()));
        }
        let token = random_token()?;
        conn.execute(
            "INSERT INTO devices(name,token_hash,created_at) VALUES(?1,?2,?3)",
            params![name, token_hash(&token), chrono::Utc::now().to_rfc3339()],
        )?;
        Ok(token)
    }
    pub fn verify_device(&self, token: &str) -> Result<Option<String>> {
        if token.len() != 64 {
            return Ok(None);
        }
        let conn = self.conn();
        let mut stmt =
            conn.prepare("SELECT name,token_hash FROM devices WHERE revoked_at IS NULL")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut found = None;
        for row in rows {
            let (name, hash) = row?;
            if matches_token(&hash, token) {
                found = Some(name);
            }
        }
        drop(stmt);
        if let Some(name) = &found {
            conn.execute(
                "UPDATE devices SET last_seen=?1 WHERE name=?2",
                params![chrono::Utc::now().to_rfc3339(), name],
            )?;
        }
        Ok(found)
    }
    pub fn list_devices(&self) -> Result<Vec<DeviceRow>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT name,created_at,last_seen,revoked_at IS NOT NULL FROM devices ORDER BY id",
        )?;
        Ok(stmt
            .query_map([], |r| {
                Ok(DeviceRow {
                    name: r.get(0)?,
                    created_at: r.get(1)?,
                    last_seen: r.get(2)?,
                    revoked: r.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?)
    }
    pub fn revoke_device(&self, name: &str) -> Result<()> {
        if self.conn().execute(
            "UPDATE devices SET revoked_at=COALESCE(revoked_at,?1) WHERE name=?2",
            params![chrono::Utc::now().to_rfc3339(), name],
        )? == 0
        {
            return Err(Error::NotFound(format!("设备 {name}")));
        }
        Ok(())
    }
    pub fn server_id(&self) -> Result<String> {
        let conn = self.conn();
        conn.execute(
            "INSERT OR IGNORE INTO metadata(key,value) VALUES('server_id',?1)",
            [format!("banzi-{}", random_token()?)],
        )?;
        Ok(conn.query_row(
            "SELECT value FROM metadata WHERE key='server_id'",
            [],
            |r| r.get(0),
        )?)
    }
}
