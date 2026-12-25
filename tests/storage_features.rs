mod support;
use banzi::{
    event::RawDir,
    memory::{Memory, RecallInput},
    paths::Dirs,
    records::{raw::RawWriter, trace},
};
#[tokio::test]
async fn raw_log_flush_compress_and_partial_tail_repair() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("s_1.ndjson");
    let writer = RawWriter::open(path.clone()).unwrap();
    writer.append(RawDir::Out, r#"{"id":1,"method":"test"}"#);
    writer.append(RawDir::In, "原始非 JSON 文本");
    writer.flush().await.unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap().lines().count(), 2);
    writer.close().await.unwrap();
    assert!(!path.exists());
    let data =
        zstd::stream::decode_all(std::fs::File::open(path.with_extension("ndjson.zst")).unwrap())
            .unwrap();
    assert!(
        String::from_utf8(data)
            .unwrap()
            .contains("原始非 JSON 文本")
    );
    let writer = RawWriter::open(path.clone()).unwrap();
    writer.append(RawDir::In, "恢复后追加");
    writer.close().await.unwrap();
    let restored =
        zstd::stream::decode_all(std::fs::File::open(path.with_extension("ndjson.zst")).unwrap())
            .unwrap();
    let restored = String::from_utf8(restored).unwrap();
    assert_eq!(restored.lines().count(), 3);
    assert!(restored.contains("原始非 JSON 文本") && restored.contains("恢复后追加"));
    std::fs::write(&path, b"{\"complete\":true}\n{\"partial\"").unwrap();
    banzi::records::raw::truncate_partial_line(&path).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"{\"complete\":true}\n");
}
#[test]
fn credentials_detected_without_flagging_commit_hash() {
    assert!(!trace::scan_secrets("-----BEGIN PRIVATE KEY-----").is_empty());
    assert!(trace::scan_secrets("05ef8ab52f9d327ca88e0eddb73c9d7b916c2571").is_empty());
}

#[tokio::test]
async fn memory_task_block_projects_existing_tasks_only_for_their_team() {
    let dir = tempfile::tempdir().unwrap();
    let store = banzi::store::Store::open_in_memory().unwrap();
    store.conn().execute_batch("INSERT INTO tasks(id,team,title,prompt,driver,state,summary,created_at,updated_at) VALUES
        (7,'demo','历史验收','私有的任务输入','me','done','上线完成','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z'),
        (8,'demo','本次进行中','目标','me','running','password=sample-not-published','2026-01-02T00:00:00Z','2026-01-02T00:00:00Z'),
        (9,'other','其他项目','目标','me','done','其他结论','2026-01-02T00:00:00Z','2026-01-02T00:00:00Z');").unwrap();
    let memory = Memory::new(Dirs {
        data: dir.path().join("data"),
        config: dir.path().join("config"),
    })
    .with_task_records(store);
    let team = "demo".into();
    let hits = memory
        .search_blocks(&team, "", Some("tasks:demo"), &[])
        .await
        .unwrap();
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].path, "t_8.md");
    let ongoing = memory
        .read_block(&team, "tasks:demo", "t_8.md")
        .await
        .unwrap();
    assert!(ongoing.contains("疑似密钥") && !ongoing.contains("sample-not-published"));
    assert!(!hits[0].snippet.contains("sample-not-published"));
    let old = memory
        .read_block(&team, "tasks:demo", "t_7.md")
        .await
        .unwrap();
    assert!(old.contains("上线完成") && !old.contains("私有的任务输入"));
    assert!(
        memory
            .read_block(&team, "tasks:demo", "t_9.md")
            .await
            .is_err()
    );
    assert!(
        memory
            .read_block(&team, "tasks:other", "t_9.md")
            .await
            .is_err()
    );
    assert!(
        memory
            .search_blocks(&team, "", Some("tasks:demo"), &["标签".into()])
            .await
            .unwrap()
            .is_empty()
    );
    let context = memory
        .recall(
            &team,
            RecallInput {
                navigation: true,
                ..Default::default()
            },
        )
        .await
        .unwrap()
        .text;
    assert!(context.contains("tasks:demo") && !context.contains("上线完成"));
}

#[path = "storage_features/memory.rs"]
mod memory;
