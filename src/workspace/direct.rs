//! 直接写入检查点:独立索引不修改用户暂存区,引用保留七天。
use super::git;
use crate::error::Result;
use std::path::{Path, PathBuf};
struct IndexFile(PathBuf);
impl Drop for IndexFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
        let _ = std::fs::remove_file(self.0.with_extension("index.lock"));
    }
}
pub async fn checkpoint(root: &Path, scratch: &Path) -> Result<Option<String>> {
    if !git::run(root, &["rev-parse", "--is-inside-work-tree"])
        .await?
        .success
    {
        return Ok(None);
    }
    let tmp = scratch;
    std::fs::create_dir_all(tmp)?;
    let stamp = chrono::Utc::now().timestamp_micros();
    let mut random = [0u8; 8];
    getrandom::fill(&mut random)
        .map_err(|e| crate::Error::Other(anyhow::anyhow!("随机数失败:{e}")))?;
    let unique = format!(
        "{stamp}-{}-{:016x}",
        std::process::id(),
        u64::from_le_bytes(random)
    );
    let index = IndexFile(tmp.join(format!("{unique}.index")));
    let env = vec![(
        "GIT_INDEX_FILE".into(),
        index.0.to_string_lossy().into_owned(),
    )];
    git::run_env(root, &["read-tree", "--empty"], &env).await?;
    git::run_env(root, &["add", "-A", "--", "."], &env).await?;
    let tree = git::run_env(root, &["write-tree"], &env)
        .await?
        .trim()
        .to_owned();
    git::run_ok(
        root,
        &[
            "update-ref",
            &format!("refs/banzi/checkpoints/{unique}"),
            &tree,
        ],
    )
    .await?;
    Ok(Some(tree))
}
pub async fn diff(root: &Path, start: &str, end: &str) -> Result<String> {
    for tree in [start, end] {
        if tree.len() < 40 || !tree.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(crate::Error::InvalidParams("检查点不是 Git 对象 ID".into()));
        }
    }
    git::run_ok(root, &["diff", start, end, "--"]).await
}
pub async fn purge(root: &Path) -> Result<()> {
    if !git::run(root, &["rev-parse", "--git-dir"]).await?.success {
        return Ok(());
    }
    let refs = git::run_ok(
        root,
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/banzi/checkpoints/",
        ],
    )
    .await?;
    let cutoff = (chrono::Utc::now() - chrono::Duration::days(7)).timestamp_micros();
    for reference in refs.lines() {
        let stamp = reference
            .rsplit('/')
            .next()
            .and_then(|n| n.split('-').next())
            .and_then(|n| n.parse::<i64>().ok());
        if stamp.is_some_and(|s| s < cutoff) {
            git::run_ok(root, &["update-ref", "-d", reference]).await?;
        }
    }
    Ok(())
}
