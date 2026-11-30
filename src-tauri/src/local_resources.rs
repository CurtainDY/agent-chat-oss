use crate::{error, harness, Resource, ResourceKind, Result, Store};
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};
use tauri::Manager;

const MAX_TEXT: u64 = 256 * 1024;

fn read_text(path: &Path) -> Result<String> {
    use std::io::Read;
    let mut content = String::new();
    fs::File::open(path)
        .map_err(error)?
        .take(MAX_TEXT + 1)
        .read_to_string(&mut content)
        .map_err(error)?;
    if content.len() as u64 > MAX_TEXT {
        return Err("资源文件超过 256 KB".into());
    }
    Ok(content)
}

fn skill(path: &Path, text: String) -> Result<Resource> {
    let metadata_name = text
        .strip_prefix("---")
        .and_then(|value| value.split("\n---").next())
        .and_then(|front| {
            front
                .lines()
                .find_map(|line| line.trim().strip_prefix("name:"))
        })
        .map(|value| value.trim().trim_matches(['\'', '"']))
        .filter(|name| !name.is_empty());
    let skill_file = path
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("SKILL.md"));
    let fallback = if skill_file {
        path.parent().and_then(Path::file_name)
    } else {
        path.file_stem()
    };
    let source_dir = if skill_file && path.is_absolute() {
        path.parent().map(Path::to_path_buf)
    } else {
        None
    };
    Ok(Resource {
        name: metadata_name
            .or_else(|| fallback.and_then(|value| value.to_str()))
            .unwrap_or("Skill")
            .into(),
        kind: ResourceKind::Skill,
        content: text,
        source_dir,
    })
}

fn config_value(text: &str) -> Result<Value> {
    if let Ok(value) = serde_json::from_str(text) {
        return Ok(value);
    }
    let parsed = toml::from_str::<toml::Value>(text).map_err(error)?;
    serde_json::to_value(parsed).map_err(error)
}

fn mcp_resources(config: &Value) -> Result<Vec<Resource>> {
    if let Some(source) = config
        .get("mcpServers")
        .or_else(|| config.get("mcp_servers"))
    {
        let map = source.as_object().ok_or("MCP 服务器列表必须是对象")?;
        return map
            .iter()
            .filter(|(_, item)| item["enabled"] != false)
            .map(|(name, item)| mcp_resource(name, item))
            .collect();
    }
    let name = config["serverName"]
        .as_str()
        .or_else(|| config["name"].as_str())
        .unwrap_or("本地 MCP");
    Ok(vec![mcp_resource(name, config)?])
}

fn mcp_resource(name: &str, value: &Value) -> Result<Resource> {
    let mut result = json!({"serverName":name});
    for field in ["command", "args", "env", "url", "headers"] {
        if let Some(content) = value.get(field) {
            result[field] = content.clone();
        }
    }
    if result["headers"].is_null() {
        if let Some(headers) = value.get("http_headers") {
            result["headers"] = headers.clone();
        }
    }
    let transport = value["transport"]
        .as_str()
        .or_else(|| value["type"].as_str())
        .unwrap_or(if result["url"].is_string() {
            "http"
        } else {
            "stdio"
        });
    result["transport"] = json!(if transport == "streamable-http" {
        "http"
    } else {
        transport
    });
    let resource = Resource {
        name: name.into(),
        kind: ResourceKind::Mcp,
        content: serde_json::to_string_pretty(&result).map_err(error)?,
        source_dir: None,
    };
    harness::mcp_config(&resource)?;
    Ok(resource)
}

#[tauri::command]
pub(crate) fn parse_local_resource(
    kind: ResourceKind,
    name: String,
    text: Option<String>,
) -> Result<Vec<Resource>> {
    let path = PathBuf::from(&name);
    let content = match text {
        Some(text) if text.len() as u64 <= MAX_TEXT => text,
        Some(_) => return Err("资源文件超过 256 KB".into()),
        None if path.is_absolute() => read_text(&path.canonicalize().map_err(error)?)?,
        None => return Err("请选择文件或输入文件绝对路径".into()),
    };
    match kind {
        ResourceKind::Skill => Ok(vec![skill(&path, content)?]),
        ResourceKind::Mcp => mcp_resources(&config_value(&content)?),
        ResourceKind::Knowledge => Err("请选择 Skill 或 MCP 类型".into()),
    }
}

#[tauri::command]
pub(crate) async fn pick_local_resource(
    app: tauri::AppHandle,
    kind: ResourceKind,
) -> Result<Option<Vec<Resource>>> {
    use tauri_plugin_dialog::DialogExt;
    tauri::async_runtime::spawn_blocking(move || {
        let picker = app.dialog().file();
        let picker = match kind {
            ResourceKind::Skill => picker.add_filter("Markdown Skill", &["md", "markdown"]),
            ResourceKind::Mcp => picker.add_filter("MCP", &["json", "toml"]),
            ResourceKind::Knowledge => return Err("请选择 Skill 或 MCP".into()),
        };
        let Some(file) = picker.blocking_pick_file() else {
            return Ok(None);
        };
        let path = file.into_path().map_err(error)?;
        let path = path.to_str().ok_or("文件路径不是有效的 Unicode")?;
        parse_local_resource(kind, path.to_owned(), None).map(Some)
    })
    .await
    .map_err(error)?
}

fn walk_skills(root: &Path, directory: &Path, depth: usize, out: &mut Vec<Resource>) {
    if depth > 10 || out.len() >= 200 {
        return;
    }
    let Ok(directory) = directory.canonicalize() else {
        return;
    };
    if !directory.starts_with(root) {
        return;
    }
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        if out.len() >= 200 {
            break;
        }
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if kind.is_dir() && !entry.file_name().to_string_lossy().starts_with('.') {
            walk_skills(root, &path, depth + 1, out);
        } else if kind.is_file() && entry.file_name().eq_ignore_ascii_case("SKILL.md") {
            if let Ok(item) = read_text(&path).and_then(|text| skill(&path, text)) {
                out.push(item);
            }
        }
    }
}

#[tauri::command]
pub(crate) fn discover_resources(
    app: tauri::AppHandle,
    store: tauri::State<'_, Store>,
    kind: ResourceKind,
) -> Result<Vec<Resource>> {
    let home = app.path().home_dir().map_err(error)?;
    let codex = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .unwrap_or(home.join(".codex"));
    let mut roots = vec![codex.clone()];
    let data = store.data.lock().map_err(error)?;
    roots.extend(
        data.config
            .projects
            .values()
            .filter_map(|project| project.directory.as_ref())
            .map(|path| path.join(".codex")),
    );
    drop(data);
    let mut results = Vec::new();
    for root in roots {
        let config = read_text(&root.join("config.toml"))
            .ok()
            .and_then(|text| config_value(&text).ok());
        match kind {
            ResourceKind::Skill => {
                if let Ok(skills) = root.join("skills").canonicalize() {
                    walk_skills(&skills, &skills, 0, &mut results);
                }
                if let Some(plugins) = config
                    .as_ref()
                    .and_then(|value| value["plugins"].as_object())
                {
                    for (key, _) in plugins.iter().filter(|(_, value)| value["enabled"] == true) {
                        let Some((plugin, publisher)) = key.split_once('@') else {
                            continue;
                        };
                        let valid = |part: &str| {
                            !part.is_empty()
                                && part != "."
                                && part != ".."
                                && part.bytes().all(|byte| {
                                    byte.is_ascii_alphanumeric()
                                        || matches!(byte, b'_' | b'-' | b'.')
                                })
                        };
                        if !valid(plugin) || !valid(publisher) {
                            continue;
                        }
                        let base = codex
                            .join("plugins")
                            .join("cache")
                            .join(publisher)
                            .join(plugin);
                        if let Ok(base) = base.canonicalize() {
                            walk_skills(&base, &base, 0, &mut results);
                        }
                    }
                }
            }
            ResourceKind::Mcp => {
                if let Some(servers) = config
                    .as_ref()
                    .and_then(|value| value["mcp_servers"].as_object())
                {
                    results.extend(
                        servers
                            .iter()
                            .filter(|(_, item)| item["enabled"] != false)
                            .filter_map(|(name, item)| mcp_resource(name, item).ok()),
                    );
                }
            }
            ResourceKind::Knowledge => {}
        }
    }
    let mut seen = BTreeSet::new();
    results.retain(|resource| seen.insert((resource.name.clone(), resource.content.clone())));
    results.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(results)
}

pub(crate) fn stage_skills(binding: &mut crate::Binding, workspace: &Path) -> Result<()> {
    for (index, resource) in binding.resources.iter_mut().enumerate() {
        let Some(source) = resource.source_dir.as_ref() else {
            continue;
        };
        let Ok(source) = source.canonicalize() else {
            resource.source_dir = None;
            continue;
        };
        let target = workspace.join("skills").join(index.to_string());
        let mut budget = (128, 8 * 1024 * 1024);
        copy_skill_files(&source, &target, 0, &mut budget)?;
        fs::create_dir_all(&target).map_err(error)?;
        fs::write(target.join("SKILL.md"), &resource.content).map_err(error)?;
        resource.source_dir = Some(PathBuf::from("skills").join(index.to_string()));
    }
    Ok(())
}

fn copy_skill_files(
    source: &Path,
    target: &Path,
    depth: usize,
    budget: &mut (usize, u64),
) -> Result<()> {
    if depth > 5 || budget.0 == 0 || budget.1 == 0 {
        return Ok(());
    }
    for entry in fs::read_dir(source).map_err(error)?.flatten() {
        if budget.0 == 0 || budget.1 == 0 {
            break;
        }
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        let kind = entry.file_type().map_err(error)?;
        let output = target.join(entry.file_name());
        if kind.is_dir() {
            copy_skill_files(&entry.path(), &output, depth + 1, budget)?;
        } else if kind.is_file() {
            use std::io::Read;
            let mut content = Vec::new();
            fs::File::open(entry.path())
                .map_err(error)?
                .take(budget.1 + 1)
                .read_to_end(&mut content)
                .map_err(error)?;
            if content.len() as u64 > budget.1 {
                continue;
            }
            fs::create_dir_all(target).map_err(error)?;
            fs::write(output, &content).map_err(error)?;
            budget.0 -= 1;
            budget.1 -= content.len() as u64;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn imports_multi_server_toml_and_ignores_disabled_entries() {
        let config = config_value("[mcp_servers.search]\ncommand='node'\nargs=['server.js']\n[mcp_servers.off]\nenabled=false").unwrap();
        let resources = mcp_resources(&config).unwrap();
        assert_eq!(resources.len(), 1);
        assert_eq!(
            harness::mcp_config(&resources[0]).unwrap()["transport"],
            "stdio"
        );
    }
}
