# 构建与发布

日常 [CI](../.github/workflows/ci.yml) 在 Windows x64、macOS Apple Silicon 和 Ubuntu x64 上构建、运行测试和检查源码。发布前还应在相应系统上安装并启动客户端，验证工作区迁移、模型配置、文件导出和更新安装。

## 准备发布

1. 确认 [更新记录](../CHANGELOG.md) 与待发版本一致。同步 `src-tauri/Cargo.toml`、`src-tauri/Cargo.lock` 和 `src-tauri/tauri.conf.json` 的应用版本。
2. 确认可公开源码及资产的权属，检查 Git 历史、构建输入和演示截图中的个人或组织信息。核对实际随安装包分发的组件，并保留相应许可证和声明。公开仓库时配置私密漏洞报告及可用的秘密扫描保护。[第三方组件](THIRD_PARTY.md) · [GitHub 仓库安全设置](https://docs.github.com/en/code-security/getting-started/quickstart-for-securing-your-repository)
3. 审阅依赖安全报告。可在本机运行已安装的 Cargo Audit，检查 [RustSec](https://rustsec.org/) 收录的锁定依赖问题。

   ```sh
   cargo audit --file src-tauri/Cargo.lock
   ```

4. 在通过 CI 的默认分支提交上创建版本标签，标签格式为 `v` 加应用版本。

## 签名打包

在 GitHub 的 `release` 环境配置以下构建参数。可为该环境启用审批，并将访问范围限制在默认分支的发布工作流。

| 参数 | 类型 | 用途 |
| --- | --- | --- |
| `AGENT_CHAT_UPDATE_ENDPOINT` | Variable | 客户端可访问的 HTTPS 更新清单地址 |
| `AGENT_CHAT_UPDATE_PUBLIC_KEY` | Variable | Tauri 更新签名公钥的内容 |
| `TAURI_SIGNING_PRIVATE_KEY` | Secret | 对应签名私钥的内容 |
| `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | Secret | 密钥有密码时提供 |

可以用 `cargo tauri signer generate --write-keys <路径>` 生成首套密钥。将私钥和密码保存在受控位置，保留备份以便签发后续版本。面向公众分发时，在生成最终 Tauri 更新签名前完成 [macOS 系统签名与公证](https://v2.tauri.app/distribute/sign/macos/) 和 [Windows 安装包签名](https://v2.tauri.app/distribute/sign/windows/)。最终 `.sig` 必须对应实际上传的更新包字节。

在默认分支手动运行 [Build signed release artifacts](../.github/workflows/release-build.yml)，填写已存在的版本标签。工作流会验证标签和应用版本，确认标签提交来自默认分支，然后构建供审阅的 GitHub Actions 构建产物。也可以在装有 Tauri CLI 的目标系统设置上述环境变量后运行：

```sh
node scripts/package-runner.mjs -- --locked
```

| 更新清单平台 | 安装包 | 更新包 |
| --- | --- | --- |
| `windows-x86_64` | NSIS `-setup.exe` | 同一 `.exe` 及对应 `.sig` |
| `darwin-aarch64` | `.dmg` | `.app.tar.gz` 及对应 `.sig` |
| `linux-x86_64` | `.AppImage` | 同一 `.AppImage` 及对应 `.sig` |

## 分发与验收

1. 下载并验收构建产物，整理系统签名、第三方许可声明和发行说明。验证从旧版本升级时工作区保留，签名或安装包被篡改时拒绝安装。
2. 创建 GitHub Release 草稿或准备 HTTPS 分发目录。上传安装包、更新包、签名文件及随包分发所需的许可声明。
3. 按 [Tauri 静态更新清单](https://v2.tauri.app/plugin/updater/#static-json-file) 生成 `latest.json`。设置与标签对应的 `version`，为通过验收的平台填入更新包的 HTTPS URL 和对应 `.sig` 的文件内容。
4. 审阅并正式发布后，确认无开发者凭据的客户端也能下载更新清单和包。正式清单只列出已验收的平台。
