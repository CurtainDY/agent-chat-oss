use crate::{compatible, credentials, execution, harness, Model, Result, TokenUsage};
use serde_json::{json, Value};
use std::{path::Path, time::Duration};
use tokio::process::Command;

async fn launch(request: Value, workspace: Option<&Path>) -> Result<String> {
    let mut command = Command::new("node");
    harness::bypass_loopback_proxy(&mut command);
    command.args(["--input-type=module", "-e", include_str!("pi_sdk.mjs")]);
    if let Some(workspace) = workspace {
        command.current_dir(workspace);
    }
    let output = harness::run_process(command, request.to_string(), "Pi SDK").await?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    if !output.status.success() {
        let failure = stdout
            .lines()
            .rev()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .find(|event| event["type"] == "error");
        return Err(failure
            .as_ref()
            .and_then(|event| event["message"].as_str())
            .unwrap_or("Pi SDK 启动失败，请检查本机 Node.js 与 Pi 安装")
            .chars()
            .take(500)
            .collect());
    }
    Ok(stdout.into_owned())
}

fn provider(value: &str) -> &str {
    match value {
        "deepseek-official" => "deepseek",
        "codex" => "openai-codex",
        other => other,
    }
}

#[tauri::command]
pub(crate) async fn pi_catalog(provider: String) -> Result<Vec<String>> {
    let output = tokio::time::timeout(
        Duration::from_secs(20),
        launch(
            json!({
                "operation":"catalog", "provider": self::provider(&provider),
            }),
            None,
        ),
    )
    .await
    .map_err(|_| "Pi 模型目录查询超时")??;
    output
        .lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|event| event["type"] == "catalog")
        .and_then(|event| serde_json::from_value(event["models"].clone()).ok())
        .ok_or_else(|| "Pi 未返回模型目录".to_owned())
}

pub(crate) async fn run(
    model: &Model,
    prompt: String,
    draft_token: Option<&str>,
    workspace: &Path,
    servers: Vec<Value>,
    tools: bool,
    details: &mut Option<execution::Details>,
) -> Result<(String, Option<TokenUsage>)> {
    let endpoint = model
        .endpoint
        .as_deref()
        .map(compatible::endpoint)
        .transpose()?;
    let key = match &endpoint {
        Some(address) => compatible::token(address, model.credential_env.as_deref(), draft_token)?,
        None if draft_token.is_some() => draft_token.map(str::to_owned),
        None => credentials::minimax_token(&model.provider)?,
    };
    let output = launch(json!({
        "operation":"run", "provider":provider(&model.provider), "model":model.model,
        "key":key, "endpoint":endpoint, "prompt":prompt, "tools":tools,
        "servers":servers.into_iter().map(|server| server["config"].clone()).collect::<Vec<_>>(),
    }), Some(workspace)).await?;
    if let Some(details) = details {
        details.observe(&output, workspace);
    }
    let (reply, usage) = harness::parse_run_events(&output);
    let reply = reply
        .filter(|text| !text.trim().is_empty())
        .ok_or("Pi 没有返回最终回复")?;
    Ok((reply, usage))
}
