use crate::{error, harness, id, Id, Member, Resource, ResourceKind, Result, Role, Store};
use std::collections::{BTreeMap, BTreeSet};
use serde::{Deserialize, Serialize};
use serde_json::json;

const MAX_PACKAGE_BYTES: usize = 128 * 1024;
const FORMAT_VERSION: u8 = 1;
const PUBLIC_LAUNCHERS: &[&str] = &[
    "bun", "bunx", "deno", "docker", "node", "npm", "npx", "pnpm", "python", "python3", "uv",
    "uvx", "yarn",
];

#[tauri::command]
pub(crate) async fn team_market_request(
    address: String, token: String, path: String, body: Option<serde_json::Value>,
) -> Result<serde_json::Value> {
    let address = crate::compatible::endpoint(&address)?;
    let url = tauri::Url::parse(&address).map_err(error)?;
    if url.scheme() != "https" && !matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")) {
        return Err("团队市场须使用 HTTPS，本机测试服务可使用 HTTP".into());
    }
    let safe_path = path == "/contents" ||
        path.strip_prefix("/contents/marketplace/").is_some_and(|tail| {
            let mut parts = tail.split('/');
            matches!(parts.next(), Some("skill" | "mcp" | "knowledge" | "talent" | "talent-group"))
                && parts.next().is_none_or(|file| file.len() <= 208 && file.ends_with(".json")
                    && file.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_')))
                && parts.next().is_none()
        }) || path.strip_prefix("/git/blobs/").is_some_and(|sha| {
            sha.len() == 40 && sha.bytes().all(|byte| byte.is_ascii_hexdigit())
        });
    if !safe_path || (body.is_some() && (!path.starts_with("/contents/marketplace/") || !path.ends_with(".json"))) {
        return Err("团队市场请求路径无效".into());
    }
    let request = json!({"address":address,"path":path,"token":token,"body":body}).to_string();
    if request.len() > 256 * 1024 { return Err("团队市场请求过大".into()); }
    let mut command = tokio::process::Command::new("node");
    harness::bypass_loopback_proxy(&mut command);
    command.args(["--input-type=module", "-e", r#"
import { readFileSync } from "node:fs";
const { address, path, token, body } = JSON.parse(readFileSync(0, "utf8"));
const headers = { Accept: "application/json" };
if (token) headers.Authorization = "Bearer " + token;
if (body) headers["Content-Type"] = "application/json";
const response = await fetch(address + path, { headers, method: body ? "PUT" : "GET",
  body: body ? JSON.stringify(body) : undefined, redirect: "error", signal: AbortSignal.timeout(15000) });
let value = null;
if (response.ok && response.body) {
  const parts = [];
  let size = 0;
  for await (const part of response.body) {
    size += part.byteLength;
    if (size > (path.startsWith("/git/blobs/") ? 256 : 2048) * 1024) throw Error("response too large");
    parts.push(part);
  }
  if (size) value = JSON.parse(Buffer.concat(parts).toString("utf8"));
}
process.stdout.write(JSON.stringify({ status: response.status, value }));
"#]);
    let output = tokio::time::timeout(std::time::Duration::from_secs(18),
        harness::run_process(command, request, "团队市场")).await.map_err(|_| "团队市场连接超时")??;
    if !output.status.success() { return Err("无法读取团队市场，请检查地址、网络和服务响应".into()); }
    serde_json::from_slice(&output.stdout).map_err(error)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Package {
    version: u8,
    name: String,
    kind: ResourceKind,
    content: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpTemplate {
    transport: McpTransport,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    command: Option<String>,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum McpTransport {
    Stdio,
    Http,
    Sse,
}

fn validate_resource(resource: &Resource) -> Result<()> {
    if resource.name.trim() != resource.name
        || resource.name.is_empty()
        || resource.name.len() > 120
        || resource.name.chars().any(char::is_control)
    {
        return Err("资源名称不能为空、超过 120 字节或含控制字符".into());
    }
    if resource.content.trim().is_empty() || resource.content.contains('\0') {
        return Err("资源内容为空或含无效字符".into());
    }
    Ok(())
}

fn read_package(package: &str) -> Result<Resource> {
    if package.len() > MAX_PACKAGE_BYTES {
        return Err("资源包超过 128 KB".into());
    }
    let parsed: Package = serde_json::from_str(package).map_err(error)?;
    if parsed.version != FORMAT_VERSION {
        return Err("此版本的资源包暂不受支持".into());
    }
    let mut resource = Resource {
        name: parsed.name,
        kind: parsed.kind,
        content: parsed.content,
        source_dir: None,
    };
    validate_resource(&resource)?;
    if resource.kind == ResourceKind::Mcp {
        let template: McpTemplate = serde_json::from_str(&resource.content)
            .map_err(|_| "市场 MCP 必须是无连接凭据的模板，请用新版重新发布")?;
        if template.command.as_deref().is_some_and(|command| {
            template.transport != McpTransport::Stdio || !PUBLIC_LAUNCHERS.contains(&command)
        }) {
            return Err("市场 MCP 模板包含未支持的启动程序".into());
        }
        let mut config = json!({
            "serverName": "market_mcp",
            "transport": template.transport,
            "marketplaceSetupRequired": true,
        });
        if template.transport == McpTransport::Stdio {
            config["command"] = json!(template.command.unwrap_or_default());
            config["args"] = json!([]);
        } else {
            config["url"] = json!("");
        }
        resource.content = serde_json::to_string_pretty(&config).map_err(error)?;
    }
    Ok(resource)
}

#[tauri::command]
pub(crate) fn market_export(store: tauri::State<'_, Store>, resource_id: Id) -> Result<String> {
    let resource = store
        .data
        .lock()
        .map_err(error)?
        .config
        .resources
        .get(&resource_id)
        .cloned()
        .ok_or("找不到本地资源")?;
    export_package(resource)
}

fn export_package(mut resource: Resource) -> Result<String> {
    validate_resource(&resource)?;
    if resource.kind == ResourceKind::Mcp {
        let config = harness::mcp_config(&resource)?;
        let transport = serde_json::from_value(config["transport"].clone()).map_err(error)?;
        let command = if transport == McpTransport::Stdio {
            config["command"]
                .as_str()
                .filter(|command| PUBLIC_LAUNCHERS.contains(command))
                .map(str::to_owned)
        } else {
            None
        };
        resource.content =
            serde_json::to_string(&McpTemplate { transport, command }).map_err(error)?;
    }
    let package = serde_json::to_string(&Package {
        version: FORMAT_VERSION,
        name: resource.name,
        kind: resource.kind,
        content: resource.content,
    })
    .map_err(error)?;
    if package.len() > MAX_PACKAGE_BYTES {
        return Err("资源包超过 128 KB".into());
    }
    Ok(package)
}

#[tauri::command]
pub(crate) fn market_preview(package: String) -> Result<Resource> {
    read_package(&package)
}

#[derive(Serialize)]
pub(crate) struct ImportResult {
    imported: bool,
}

fn import_resource(store: &Store, resource: Resource) -> Result<ImportResult> {
    store.update(|data| {
        let resources = &mut data.config.resources;
        if resources.values().any(|existing| existing == &resource) {
            return Ok(ImportResult { imported: false });
        }
        resources.insert(id(), resource);
        Ok(ImportResult { imported: true })
    })
}

#[tauri::command]
pub(crate) fn market_import(
    store: tauri::State<'_, Store>,
    package: String,
) -> Result<ImportResult> {
    import_resource(&store, read_package(&package)?)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Talent {
    name: String,
    description: String,
    instructions: String,
    resources: Vec<usize>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TalentPackage {
    version: u8,
    name: String,
    kind: String,
    roles: Vec<Talent>,
    resources: Vec<Package>,
}

fn validated_talents(package: &str) -> Result<(TalentPackage, Vec<Resource>)> {
    if package.len() > MAX_PACKAGE_BYTES {
        return Err("人才包超过 128 KB".into());
    }
    let parsed: TalentPackage = serde_json::from_str(package).map_err(error)?;
    let count = parsed.roles.len();
    if parsed.version != FORMAT_VERSION || !matches!((parsed.kind.as_str(), count),
        ("talent", 1) | ("talent-group", 2..=24)) || parsed.resources.len() > 128
    {
        return Err("人才包的版本、类型、角色数量或资源数量无效".into());
    }
    let valid_name = |name: &str| !name.is_empty() && name.len() <= 120
        && name == name.trim() && !name.chars().any(char::is_control);
    if !valid_name(&parsed.name) {
        return Err("人才包名称无效".into());
    }
    for role in &parsed.roles {
        if !valid_name(&role.name) || role.description.trim().is_empty()
            || role.resources.iter().collect::<BTreeSet<_>>().len() != role.resources.len()
            || role.resources.iter().any(|index| *index >= parsed.resources.len())
        {
            return Err("人才包中的角色或资源引用无效".into());
        }
    }
    let resources = parsed.resources.iter()
        .map(|item| read_package(&serde_json::to_string(item).map_err(error)?))
        .collect::<Result<Vec<_>>>()?;
    Ok((parsed, resources))
}

#[tauri::command]
pub(crate) fn market_export_talents(
    store: tauri::State<'_, Store>, name: String, role_ids: Vec<Id>,
) -> Result<String> {
    if role_ids.is_empty() || role_ids.len() > 24
        || role_ids.iter().collect::<BTreeSet<_>>().len() != role_ids.len()
    {
        return Err("人才使用一个角色，人才组使用 2 至 24 个不同角色".into());
    }
    let data = store.data.lock().map_err(error)?;
    let mut indexes = BTreeMap::new();
    let mut resources = Vec::new();
    let mut roles = Vec::new();
    for role_id in role_ids {
        let role = data.config.roles.get(&role_id).ok_or("找不到要发布的角色")?;
        let mut references = BTreeSet::new();
        for resource_id in &role.resources {
            let index = if let Some(index) = indexes.get(resource_id) {
                *index
            } else {
                let resource = data.config.resources.get(resource_id).ok_or("找不到角色关联资源")?;
                let resource = serde_json::from_str(&export_package(resource.clone())?).map_err(error)?;
                let index = resources.len();
                resources.push(resource);
                indexes.insert(resource_id, index);
                index
            };
            references.insert(index);
        }
        roles.push(Talent {
            name: role.name.trim().into(),
            description: role.description.clone(),
            instructions: role.instructions.clone(),
            resources: references.into_iter().collect(),
        });
    }
    let kind = if roles.len() == 1 { "talent" } else { "talent-group" };
    let name = if roles.len() == 1 { roles[0].name.clone() } else { name.trim().to_owned() };
    let package = serde_json::to_string(&TalentPackage {
        name, kind: kind.into(), version: FORMAT_VERSION, roles, resources,
    }).map_err(error)?;
    validated_talents(&package)?;
    Ok(package)
}

#[tauri::command]
pub(crate) fn market_preview_talents(package: String) -> Result<TalentPackage> {
    validated_talents(&package).map(|(packet, _)| packet)
}

#[tauri::command]
pub(crate) fn market_import_talents(
    store: tauri::State<'_, Store>, package: String, model_id: Id, project_id: Option<Id>,
) -> Result<usize> {
    let (package, resources) = validated_talents(&package)?;
    store.update(|data| {
        let config = &mut data.config;
        if !config.models.contains_key(&model_id)
            || project_id.as_ref().is_some_and(|id| !config.projects.contains_key(id))
        {
            return Err("请选择已有的本地模型或项目".into());
        }
        let available: Vec<_> = resources.into_iter().map(|resource| {
            if let Some((id, _)) = config.resources.iter().find(|(_, entry)| **entry == resource) {
                return id.clone();
            }
            let id = id();
            config.resources.insert(id.clone(), resource);
            id
        }).collect();
        let mut installed = 0;
        for role in package.roles {
            let resources = role.resources.iter().map(|index| available[*index].clone())
                .collect::<BTreeSet<_>>().into_iter().collect::<Vec<_>>();
            let existing = config.roles.iter().find(|(_, existing)| {
                existing.name == role.name && existing.description == role.description
                    && existing.instructions == role.instructions && existing.model == model_id
                    && existing.harness.is_empty()
                    && existing.resources.iter().cloned().collect::<BTreeSet<_>>()
                        == resources.iter().cloned().collect()
            }).map(|(id, _)| id.clone());
            let role_id = existing.unwrap_or_else(|| {
                let id = id();
                config.roles.insert(id.clone(), Role {
                    name: role.name, description: role.description, instructions: role.instructions,
                    model: model_id.clone(), harness: String::new(), resources,
                });
                installed += 1;
                id
            });
            if let Some(project) = project_id.as_ref().and_then(|id| config.projects.get_mut(id)) {
                let resources = config.roles[&role_id].resources.clone();
                project.members.entry(role_id).or_insert(Member {
                    model: Some(model_id.clone()), harness: None, resources: Some(resources),
                });
            }
        }
        config.validate()?;
        Ok(installed)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn mcp(content: serde_json::Value) -> String {
        json!({ "version": 1, "name": "示例", "kind": "mcp", "content": content.to_string() })
            .to_string()
    }

    #[test]
    fn rejects_oversized_unknown_and_credential_bearing_packages() {
        assert!(read_package(&" ".repeat(MAX_PACKAGE_BYTES + 1)).is_err());
        assert!(
            read_package(r#"{"version":2,"name":"A","kind":"skill","content":"text"}"#).is_err()
        );
        assert!(read_package(&mcp(json!({
            "serverName": "client", "transport": "stdio", "command": "client", "env": {"TOKEN": "secret"}
        }))).is_err());
        assert!(read_package(&mcp(json!({
            "transport": "stdio", "command": "npx", "args": ["--api-key", "review-fake-secret"]
        })))
        .is_err());
        assert!(read_package(&mcp(json!({
            "serverName": "client", "transport": "http", "url": "https://example.com/mcp?token=secret"
        }))).is_err());
        assert!(read_package(&mcp(json!({
            "transport": "stdio", "command": "review-fake-secret"
        })))
        .is_err());
    }

    #[test]
    fn publishing_mcp_exports_only_known_launchers_and_transport() {
        let resource = |content: serde_json::Value| Resource {
            name: "示例".into(),
            kind: ResourceKind::Mcp,
            content: content.to_string(),
            source_dir: None,
        };
        let stdio = export_package(resource(json!({
            "serverName": "local-private-name", "transport": "stdio", "command": "npx",
            "args": ["--api-key", "fake-cli-secret", "--token=fake-inline-secret"],
            "env": {"API_KEY": "fake-env-secret"}, "cwd": "local-private-path"
        })))
        .unwrap();
        let published: Package = serde_json::from_str(&stdio).unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&published.content).unwrap(),
            json!({"transport": "stdio", "command": "npx"})
        );
        assert!(!stdio.contains("secret"));
        assert!(!stdio.contains("local-private"));

        let remote = export_package(resource(json!({
            "serverName": "private-server", "transport": "http",
            "url": "https://example.com/private/path-secret?token=query-secret",
            "headers": {"Authorization": "Bearer fake-header-secret"}
        })))
        .unwrap();
        let published: Package = serde_json::from_str(&remote).unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&published.content).unwrap(),
            json!({"transport": "http"})
        );
        assert!(!remote.contains("secret"));
        assert!(!remote.contains("example.com"));
    }

    #[test]
    fn import_persists_once_and_does_not_bind_or_execute_mcp() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("workspace.json");
        let store = Store::load(path.clone()).unwrap();
        let package = mcp(json!({
            "transport": "stdio", "command": "npx"
        }));
        assert!(
            import_resource(&store, read_package(&package).unwrap())
                .unwrap()
                .imported
        );
        assert!(
            !import_resource(&store, read_package(&package).unwrap())
                .unwrap()
                .imported
        );
        let reloaded = Store::load(path).unwrap();
        let data = reloaded.data.lock().unwrap();
        assert_eq!(data.config.resources.len(), 1);
        assert!(data.config.roles.is_empty());
        let imported = data.config.resources.values().next().unwrap();
        assert_eq!(
            harness::mcp_config(imported).unwrap()["marketplaceSetupRequired"],
            true
        );
        assert!(harness::runtime_mcp_config(imported).is_err());
    }

    #[test]
    fn talent_group_rejects_invalid_references_and_nested_mcp_credentials() {
        let template: serde_json::Value = serde_json::from_str(&mcp(json!({
            "transport":"stdio", "command":"npx"
        }))).unwrap();
        let mut packet = json!({"version":1,"name":"Collaboration","kind":"talent-group",
            "roles":[
                {"name":"Editor","description":"Edit","instructions":"Edit the document","resources":[0]},
                {"name":"Reviewer","description":"Review","instructions":"Review the document","resources":[0]}
            ],
            "resources":[template]
        });
        let (_, installed) = validated_talents(&packet.to_string()).unwrap();
        assert!(harness::runtime_mcp_config(&installed[0]).is_err());
        let mut out_of_range = packet.clone();
        out_of_range["roles"][1]["resources"] = json!([1]);
        assert!(validated_talents(&out_of_range.to_string()).is_err());
        packet["resources"][0]["content"] = json!(json!({
            "transport":"http", "headers":{"Authorization":"Bearer fixture-private"}
        }).to_string());
        assert!(validated_talents(&packet.to_string()).is_err());
    }
}
