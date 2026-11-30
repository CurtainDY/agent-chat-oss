use crate::{error, Result, Status, Store};
use serde_json::{json, Value};
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use tauri::{AppHandle, State, Url};
use tauri_plugin_updater::{Update, UpdaterExt};

#[derive(Default)]
pub(crate) struct InstallInProgress(AtomicBool);

struct InstallGuard<'a>(&'a AtomicBool);

impl Drop for InstallGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

async fn available(app: &AppHandle) -> Result<Option<Update>> {
    let endpoint = option_env!("AGENT_CHAT_UPDATE_ENDPOINT").ok_or("尚未配置签名更新源")?;
    let pubkey = option_env!("AGENT_CHAT_UPDATE_PUBLIC_KEY").ok_or("尚未配置签名公钥")?;
    let endpoint = Url::parse(endpoint).map_err(error)?;
    if endpoint.scheme() != "https" || !endpoint.username().is_empty() || endpoint.password().is_some() {
        return Err("签名更新源须使用不含凭据的 HTTPS 地址".into());
    }
    let updater = app
        .updater_builder()
        .pubkey(pubkey.trim())
        .endpoints(vec![endpoint])
        .map_err(error)?
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(error)?;
    updater.check().await.map_err(error)
}

#[tauri::command]
pub(crate) async fn check_update(app: AppHandle) -> Result<Value> {
    let current = app.package_info().version.to_string();
    if option_env!("AGENT_CHAT_UPDATE_ENDPOINT").is_none() {
        return Ok(json!({ "mode":"tags", "current":current,
            "repository":option_env!("AGENT_CHAT_RELEASE_REPOSITORY").unwrap_or("CurtainDY/agent-chat-oss") }));
    }
    let update = available(&app).await?;
    Ok(json!({ "mode":"signed", "current":current,
        "version":update.as_ref().map(|value| &value.version),
        "notes":update.as_ref().and_then(|value| value.body.as_deref()) }))
}

#[tauri::command]
pub(crate) fn open_releases() -> Result<()> {
    let repository = option_env!("AGENT_CHAT_RELEASE_REPOSITORY").unwrap_or("CurtainDY/agent-chat-oss");
    if repository.split('/').count() != 2
        || repository.split('/').any(|part| {
            part.is_empty()
                || matches!(part, "." | "..")
                || !part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        })
    {
        return Err("发布仓库地址无效".into());
    }
    let url = format!("https://github.com/{repository}/releases");
    let opener = if cfg!(target_os = "windows") {
        "explorer.exe"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    std::process::Command::new(opener)
        .arg(url)
        .spawn()
        .map_err(error)?;
    Ok(())
}

#[tauri::command]
pub(crate) async fn install_update(
    app: AppHandle,
    store: State<'_, Store>,
    progress: State<'_, InstallInProgress>,
    version: String,
) -> Result<()> {
    if progress.0.swap(true, Ordering::AcqRel) {
        return Err("已有更新正在下载或等待安装".into());
    }
    let _guard = InstallGuard(&progress.0);
    let update = available(&app)
        .await?
        .filter(|update| update.version == version)
        .ok_or("待安装版本已变更，请重新检查更新")?;
    if update.download_url.scheme() != "https" {
        return Err("更新包须通过 HTTPS 下载".into());
    }
    let bytes = update.download(|_, _| {}, || {}).await.map_err(error)?;
    loop {
        let idle = {
            let mut data = store.data.lock().map_err(error)?;
            let idle = data.turns.iter().all(|turn| turn.status != Status::Running);
            if idle {
                data.installing_update = true;
            }
            idle
        };
        if idle {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    if let Err(reason) = update.install(bytes) {
        store.data.lock().map_err(error)?.installing_update = false;
        return Err(error(reason));
    }
    app.restart();
}

#[cfg(target_os = "macos")]
pub(crate) fn install_menu(app: &mut tauri::App) -> tauri::Result<()> {
    use tauri::{
        menu::{MenuBuilder, SubmenuBuilder},
        Manager,
    };
    let menu = SubmenuBuilder::new(app, "Agent 群聊")
        .text("check-update", "检查更新…")
        .separator()
        .quit()
        .build()?;
    let edit = SubmenuBuilder::new(app, "编辑")
        .undo()
        .redo()
        .separator()
        .cut()
        .copy()
        .paste()
        .select_all()
        .build()?;
    app.set_menu(MenuBuilder::new(app).items(&[&menu, &edit]).build()?)?;
    app.on_menu_event(|app, event| {
        if event.id().as_ref() == "check-update" {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.eval("window.checkAppUpdate()");
            }
        }
    });
    Ok(())
}
