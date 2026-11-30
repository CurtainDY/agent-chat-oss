use crate::{execution, harness, Model, Result, TokenUsage};
use serde_json::{json, Value};
use std::{env, path::Path};
use tokio::process::Command;

pub(crate) fn validate(model: &Model) -> Result<()> {
    if model.provider != "anthropic"
        || model.subscription
        || model.endpoint.is_some()
        || model.harness_id.is_some()
        || model.harness.is_some()
    {
        return Err("Claude Code 需要 Anthropic API 模型。请更换模型或选择其他 Harness。".into());
    }
    Ok(())
}

pub(crate) async fn run(
    model: &Model,
    prompt: String,
    workspace: &Path,
    servers: Vec<Value>,
    tools: bool,
    details: &mut Option<execution::Details>,
) -> Result<(String, Option<TokenUsage>)> {
    validate(model)?;
    let variable = model
        .credential_env
        .as_deref()
        .unwrap_or("ANTHROPIC_API_KEY");
    let key = env::var(variable)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| {
            format!("Claude Code 缺少 API Key。请设置环境变量 {variable} 后重新启动应用。")
        })?;
    let mut command = Command::new("node");
    harness::bypass_loopback_proxy(&mut command);
    command
        .args(["--input-type=module", "-e", include_str!("claude_sdk.mjs")])
        .current_dir(workspace)
        .env_remove("CLAUDE_CODE_OAUTH_TOKEN")
        .env_remove("ANTHROPIC_AUTH_TOKEN")
        .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")
        .env("ANTHROPIC_API_KEY", key);
    let output = harness::run_process(command, json!({
        "model": model.model,
        "prompt": prompt,
        "tools": tools,
        "servers": servers.into_iter().map(|server| server["config"].clone()).collect::<Vec<_>>(),
    }).to_string(), "Claude Agent SDK").await?;
    let events = String::from_utf8_lossy(&output.stdout);
    if let Some(details) = details {
        details.observe(&events, workspace);
    }
    if !output.status.success() {
        return Err(events
            .lines()
            .rev()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .find(|event| event["type"] == "error")
            .and_then(|event| event["message"].as_str().map(str::to_owned))
            .unwrap_or_else(|| {
                "Claude Agent SDK 启动失败，请检查 Node.js 和 SDK 安装。".to_owned()
            }));
    }
    let (reply, usage) = harness::parse_run_events(&events);
    let reply = reply
        .filter(|text| !text.trim().is_empty())
        .ok_or("Claude Code 没有返回最终回复")?;
    Ok((reply, usage))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_configuration_rejects_codex_credentials_and_dsh_profiles() {
        let mut model: Model = serde_json::from_value(json!({
            "name": "Claude", "model": "sonnet", "provider": "anthropic", "subscription": false,
            "engine": "claude_code",
        }))
        .unwrap();
        assert!(validate(&model).is_ok());
        model.subscription = true;
        assert!(validate(&model).is_err());
        model.subscription = false;
        model.harness_id = Some("dsh-profile".into());
        assert!(validate(&model).is_err());
    }
}
