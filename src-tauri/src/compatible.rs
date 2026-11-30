use crate::{credentials, error, harness, Model, Result};
use serde_json::{json, Value};
use std::{env, time::Duration};

pub(crate) fn endpoint(value: &str) -> Result<String> {
    let parsed = tauri::Url::parse(value.trim()).map_err(|_| "请输入有效的模型服务地址")?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err("模型地址须为不含凭据或查询参数的 HTTP(S) URL".into());
    }
    Ok(parsed.as_str().trim_end_matches('/').to_owned())
}

pub(crate) fn validate(model: &Model) -> Result<()> {
    if let Some(value) = &model.endpoint {
        endpoint(value)?;
    }
    if model.credential_env.as_ref().is_some_and(|name| {
        name.is_empty()
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    }) {
        return Err("API Key 环境变量名只能包含字母、数字和下划线".into());
    }
    if matches!(model.provider.as_str(), "ollama-local" | "chat-completions")
        && model.endpoint.is_none()
    {
        return Err("请填写兼容模型服务地址".into());
    }
    Ok(())
}

pub(crate) fn token(
    address: &str,
    variable: Option<&str>,
    draft: Option<&str>,
) -> Result<Option<String>> {
    if let Some(value) = draft {
        return Ok(Some(value.to_owned()));
    }
    if let Some(secret) = credentials::compatible_token(address)? {
        return Ok(Some(secret));
    }
    Ok(variable
        .and_then(|name| env::var(name).ok())
        .filter(|secret| !secret.is_empty()))
}

#[tauri::command]
pub(crate) async fn compatible_catalog(
    base_url: String,
    credential_env: Option<String>,
    draft_token: Option<String>,
) -> Result<Vec<String>> {
    let address = endpoint(&base_url)?;
    let secret = token(&address, credential_env.as_deref(), draft_token.as_deref())?;
    let (program, script) = (
        "node",
        r#"
import { readFileSync } from "node:fs";
const { address, key } = JSON.parse(readFileSync(0, "utf8"));
const headers = key ? { authorization: "Bearer " + key } : {};
const response = await fetch(address + "/models", { headers, redirect: "error", signal: AbortSignal.timeout(8000) });
if (!response.ok) throw Error("HTTP " + response.status);
const result = await response.json();
process.stdout.write(JSON.stringify((result.data ?? []).map(item => item.id).filter(id => typeof id === "string")));
"#,
    );
    let mut command = tokio::process::Command::new(program);
    harness::bypass_loopback_proxy(&mut command);
    command.args(["--input-type=module", "-e", script]);
    let output = tokio::time::timeout(
        Duration::from_secs(12),
        harness::run_process(
            command,
            json!({"address":address,"key":secret}).to_string(),
            "模型目录",
        ),
    )
    .await
    .map_err(|_| "获取模型目录超时")??;
    if !output.status.success() {
        return Err("无法读取模型目录，请检查地址和 API Key".into());
    }
    serde_json::from_slice(&output.stdout).map_err(error)
}

pub(crate) fn overlay(model: &Model, address: &str) -> Value {
    json!({ "id":"llm-pi-ai","config":{"providers":{(&model.provider):{
        "api":"openai-completions","baseURL":address,"apiKeyEnv":"AGENT_CHAT_COMPATIBLE_API_KEY",
        "models":[{"id":model.model}]
    }}}})
}
