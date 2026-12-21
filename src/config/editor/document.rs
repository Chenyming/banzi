//! 在现有 TOML 上逐项修改，保留其他字段、注释和未经过浏览器转换的值。
use crate::{Error, Result};
use serde::Deserialize;
use serde_json::{Value, json};
use toml_edit::{Array, DocumentMut, InlineTable, Item, Table};

#[derive(Debug, Clone, Deserialize, serde::Serialize)]
#[serde(untagged)]
pub(super) enum Part {
    Key(String),
    Index(usize),
}

#[derive(Debug, Clone, Deserialize, serde::Serialize)]
pub struct Change {
    path: Vec<Part>,
    // 每个值采用 TOML 字面量，避免 JavaScript 把大整数舍入。
    literal: Option<String>,
}

pub(super) fn parse(text: &str) -> Result<Value> {
    let table: toml::Table =
        toml::from_str(text).map_err(|e| Error::InvalidParams(e.to_string()))?;
    Ok(serde_json::to_value(table)?)
}

pub(super) fn render(text: &str, changes: Vec<Change>) -> Result<String> {
    if changes.is_empty() {
        return Ok(text.into());
    }
    let mut doc: DocumentMut = text
        .parse()
        .map_err(|e: toml_edit::TomlError| Error::InvalidParams(e.to_string()))?;
    for change in changes {
        let value = change
            .literal
            .map(|raw| {
                raw.parse::<toml_edit::Value>()
                    .map_err(|e| Error::InvalidParams(e.to_string()))
            })
            .transpose()?;
        let mut item = doc.as_item_mut();
        let Some((last, parents)) = change.path.split_last() else {
            return Err(invalid_path());
        };
        for (i, part) in parents.iter().enumerate() {
            match part {
                Part::Key(key) => {
                    let inline = item.is_inline_table();
                    let table = item.as_table_like_mut().ok_or_else(invalid_path)?;
                    if !table.contains_key(key) {
                        let child = match change.path[i + 1] {
                            Part::Index(_)
                                if !inline
                                    && i + 1 == parents.len()
                                    && value
                                        .as_ref()
                                        .is_some_and(toml_edit::Value::is_inline_table) =>
                            {
                                Item::ArrayOfTables(toml_edit::ArrayOfTables::new())
                            }
                            Part::Index(_) => Item::Value(Array::new().into()),
                            Part::Key(_) if inline => Item::Value(InlineTable::new().into()),
                            Part::Key(_) => Item::Table(Table::new()),
                        };
                        table.insert(key, child);
                    }
                    item = table.get_mut(key).ok_or_else(invalid_path)?;
                }
                Part::Index(index) => item = item.get_mut(*index).ok_or_else(invalid_path)?,
            }
        }
        if let Part::Key(key) = last {
            let inline = item.is_inline_table();
            let table = item.as_table_like_mut().ok_or_else(invalid_path)?;
            if let Some(mut value) = value {
                if let Some(previous) = table.get(key).and_then(Item::as_value) {
                    *value.decor_mut() = previous.decor().clone();
                }
                let next = match value {
                    toml_edit::Value::InlineTable(t) if !inline => Item::Table(t.into_table()),
                    value => Item::Value(value),
                };
                if let Some(previous) = table.get_mut(key) {
                    *previous = next;
                } else {
                    table.insert(key, next);
                }
            } else {
                table.remove(key);
            }
        } else if let Part::Index(index) = last {
            if let Some(array) = item.as_array_of_tables_mut() {
                if *index > array.len() || (*index == array.len() && value.is_none()) {
                    return Err(invalid_path());
                }
                if let Some(value) = value {
                    let table = Item::Value(value)
                        .into_table()
                        .map_err(|_| invalid_path())?;
                    if *index == array.len() {
                        array.push(table);
                    } else {
                        *array.get_mut(*index).ok_or_else(invalid_path)? = table;
                    }
                } else {
                    array.remove(*index);
                }
            } else {
                let array = item.as_array_mut().ok_or_else(invalid_path)?;
                if *index > array.len() || (*index == array.len() && value.is_none()) {
                    return Err(invalid_path());
                }
                match value {
                    Some(v) if *index == array.len() => array.push(v),
                    Some(v) => {
                        array.replace(*index, v);
                    }
                    None => {
                        array.remove(*index);
                    }
                }
            }
        }
    }
    Ok(doc.to_string())
}

fn invalid_path() -> Error {
    Error::InvalidParams("字段路径与当前 TOML 结构不符".into())
}

pub(super) fn preview(text: String) -> Value {
    match parse(&text) {
        Ok(data) => json!({"text":text,"data":data}),
        Err(error) => json!({"text":text,"error":error.to_string()}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_keep_comments_and_untouched_integer_precision() {
        let text = "# 开头\n[workspace]\n# 保留字段注释\ncache_disk_limit_gb = 3 # 上限\n[sizes]\nbig = 9007199254740993\n";
        let edits = json!([{"path":["workspace","cache_disk_limit_gb"],"literal":"7"}]);
        let result = render(text, serde_json::from_value(edits).unwrap()).unwrap();
        assert_eq!(result, text.replace(" = 3", " = 7"));
    }

    #[test]
    fn edits_cover_inline_maps_nested_arrays_and_table_arrays() {
        let text = "[roots.src]\ncommands = { check = 'old' }\n[[members]]\nid = 'a'\n";
        let edits = json!([
            {"path":["roots","src","commands","check"],"literal":"\"new\""},
            {"path":["members",1],"literal":"{}"},
            {"path":["members",1,"skills",0],"literal":"\"build\""},
            {"path":["members",0],"literal":null},
            {"path":["templates",0],"literal":"{ id = 'release' }"},
        ]);
        let result = render(text, serde_json::from_value(edits).unwrap()).unwrap();
        assert!(result.contains("[[templates]]"));
        let data = parse(&result).unwrap();
        assert_eq!(data["roots"]["src"]["commands"]["check"], "new");
        assert_eq!(data["members"], json!([{"skills":["build"]}]));
        assert_eq!(data["templates"][0]["id"], "release");
    }
}
