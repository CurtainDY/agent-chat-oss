use crate::{error, id, Id, ResourceKind, Result, RunMetrics, Store, Turn};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    path::Path,
};

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Details {
    pub request: String,
    pub resources: Vec<String>,
    pub tools: Vec<ToolUse>,
    pub artifacts: Vec<Artifact>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct ToolUse {
    name: String,
    status: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Artifact {
    id: Id,
    name: String,
    extension: String,
    content: String,
}

const MAX_FILE: u64 = 512 * 1024;

impl Details {
    pub(crate) fn observe(&mut self, events: &str, workspace: &Path) {
        let mut seen = BTreeMap::new();
        let mut delivered = BTreeSet::new();
        for event in events
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        {
            let Some(call_id) = event["callId"].as_str() else {
                continue;
            };
            match event["type"].as_str() {
                Some("tool_call") if self.tools.len() < 100 => {
                    let Some(name) = event["tool"].as_str() else {
                        continue;
                    };
                    let paths = if matches!(name, "present" | "write_artifact") {
                        event["input"]["files"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|entry| entry["path"].as_str().map(str::to_owned))
                            .collect()
                    } else {
                        Vec::new()
                    };
                    seen.insert(call_id.to_owned(), (self.tools.len(), paths));
                    self.tools.push(ToolUse {
                        name: name.chars().take(100).collect(),
                        status: "已调用".into(),
                    });
                }
                Some("tool_result") => {
                    let Some((index, paths)) = seen.remove(call_id) else {
                        continue;
                    };
                    let completed = event["status"] == "completed";
                    self.tools[index].status = if completed { "已完成" } else { "失败" }.into();
                    if completed {
                        for path in paths {
                            if self.artifacts.len() >= 8 {
                                break;
                            }
                            if let Some(file) = read_artifact(workspace, &path, &mut delivered) {
                                self.artifacts.push(file);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

fn read_artifact(
    workspace: &Path,
    source: &str,
    delivered: &mut BTreeSet<std::path::PathBuf>,
) -> Option<Artifact> {
    let root = workspace.canonicalize().ok()?;
    let candidate = workspace.join(source).canonicalize().ok()?;
    if !candidate.starts_with(&root) || !candidate.is_file() || !delivered.insert(candidate.clone())
    {
        return None;
    }
    let extension = candidate.extension()?.to_str()?.to_ascii_lowercase();
    if !matches!(extension.as_str(), "md" | "txt" | "csv" | "tsv" | "json") {
        return None;
    }
    let mut content = String::new();
    fs::File::open(&candidate)
        .ok()?
        .take(MAX_FILE + 1)
        .read_to_string(&mut content)
        .ok()?;
    if content.len() as u64 > MAX_FILE {
        return None;
    }
    Some(Artifact {
        id: id(),
        name: candidate.file_name()?.to_string_lossy().into_owned(),
        extension,
        content,
    })
}

pub(crate) fn metrics_details(binding: &crate::Binding, message: &str, tools: bool) -> Details {
    Details {
        request: message.chars().take(24_000).collect(),
        resources: binding
            .resources
            .iter()
            .filter(|resource| tools || resource.kind != ResourceKind::Mcp)
            .map(|resource| resource.name.clone())
            .collect(),
        tools: vec![],
        artifacts: vec![],
    }
}

fn artifacts(turn: &Turn) -> impl Iterator<Item = &Artifact> {
    let metrics = turn
        .tasks
        .iter()
        .filter_map(|task| task.metrics.as_ref())
        .chain(turn.summary_metrics.iter())
        .chain(turn.host_messages.iter().map(|message| &message.metrics));
    metrics
        .filter_map(|value: &RunMetrics| value.execution.as_ref())
        .flat_map(|execution| &execution.artifacts)
}

fn opened_copy(store: &Store, turn: &str, artifact: &Artifact) -> Result<std::path::PathBuf> {
    if uuid::Uuid::parse_str(turn).is_err()
        || uuid::Uuid::parse_str(&artifact.id).is_err()
        || !matches!(
            artifact.extension.as_str(),
            "md" | "txt" | "csv" | "tsv" | "json"
        )
    {
        return Err("产出文件标识无效".into());
    }
    Ok(store
        .path
        .parent()
        .ok_or("没有工作区目录")?
        .join("artifacts")
        .join(turn)
        .join(format!("{}.{}", artifact.id, artifact.extension)))
}

#[tauri::command]
pub(crate) fn open_artifact(
    store: tauri::State<'_, Store>,
    turn_id: Id,
    artifact_id: Id,
) -> Result<()> {
    let path = {
        let data = store.data.lock().map_err(error)?;
        let turn = data
            .turns
            .iter()
            .find(|turn| turn.id == turn_id)
            .ok_or("找不到该轮对话")?;
        let artifact = artifacts(turn)
            .find(|artifact| artifact.id == artifact_id)
            .ok_or("找不到产出文件")?;
        let path = opened_copy(&store, &turn_id, artifact)?;
        fs::create_dir_all(path.parent().ok_or("产出文件目录无效")?).map_err(error)?;
        fs::write(&path, &artifact.content).map_err(error)?;
        path
    };
    let opener = if cfg!(target_os = "windows") {
        "explorer.exe"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    std::process::Command::new(opener)
        .arg(path)
        .spawn()
        .map_err(error)?;
    Ok(())
}

pub(crate) fn purge_copies(store: &Store, turns: &[Turn]) {
    for turn in turns {
        for artifact in artifacts(turn) {
            if let Ok(path) = opened_copy(store, &turn.id, artifact) {
                if let Err(reason) = fs::remove_file(path) {
                    if reason.kind() != std::io::ErrorKind::NotFound {
                        eprintln!("清理产出副本失败：{reason}");
                    }
                }
            }
        }
    }
}

#[tauri::command]
pub(crate) fn clear_chat(store: tauri::State<'_, Store>, chat_id: Id, delete: bool) -> Result<()> {
    let removed = store.update(|data| {
        if !data.config.chats.contains_key(&chat_id) {
            return Err("群聊不存在".into());
        }
        if data
            .turns
            .iter()
            .any(|turn| turn.chat == chat_id && turn.status == crate::Status::Running)
        {
            return Err("请先停止或等待当前任务结束".into());
        }
        let mut removed = Vec::new();
        data.turns.retain(|turn| {
            if turn.chat != chat_id {
                return true;
            }
            removed.push(turn.clone());
            false
        });
        crate::project_tasks::clear_chat_records(&mut data.config, &chat_id, delete);
        if delete {
            data.config.chats.remove(&chat_id);
        }
        Ok(removed)
    })?;
    purge_copies(&store, &removed);
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_successfully_presented_workspace_files_are_kept() {
        let temp = tempfile::tempdir().unwrap();
        let work = temp.path().join("work");
        fs::create_dir(&work).unwrap();
        fs::write(work.join("report.md"), "报告").unwrap();
        fs::write(work.join("denied.txt"), "调用失败").unwrap();
        fs::write(temp.path().join("outside.md"), "外部文件").unwrap();
        let mut trace = Details {
            request: String::new(),
            resources: vec![],
            tools: vec![],
            artifacts: vec![],
        };
        trace.observe(r#"
{"type":"tool_call","tool":"present","callId":"ok","input":{"files":[{"path":"report.md"},{"path":"../outside.md"}]}}
{"type":"tool_result","callId":"ok","status":"completed"}
{"type":"tool_call","tool":"present","callId":"blocked","input":{"files":[{"path":"denied.txt"}]}}
{"type":"tool_result","callId":"blocked","status":"error"}
"#, &work);
        assert_eq!(trace.artifacts.len(), 1);
        assert_eq!(trace.artifacts[0].content, "报告");
        assert_eq!(trace.tools[1].status, "失败");
    }
}
