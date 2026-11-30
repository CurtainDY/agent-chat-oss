# 参与贡献

Agent 群聊使用 Rust、Tauri 2 和原生 HTML、CSS、JavaScript。Rust 客户端逻辑在 `src-tauri/src`，界面代码在 `ui`，市场服务和打包脚本在 `scripts`。

## 本地开发

安装稳定版 Rust、Node.js 24 和 [Tauri 系统依赖](https://v2.tauri.app/start/prerequisites/)。Windows 使用 MSVC 工具链和 WebView2，macOS 使用 Xcode Command Line Tools，Linux 需要 WebKitGTK 4.1 等系统库。

```sh
cargo run --locked --manifest-path src-tauri/Cargo.toml
cargo test --locked --manifest-path src-tauri/Cargo.toml
cargo clippy --locked --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
```

运行自动化测试只需要本机工具链。模型连接的人工验收使用自己的账号和本地配置。测试和截图使用演示数据，避免把工作区快照、真实聊天、MCP 凭据和签名私钥放入提交。

## 提交变更

- 在 Issue 中说明影响范围和复现步骤。安全漏洞按 [安全报告流程](SECURITY.md) 私下提交。
- Pull Request 说明用户可见的变化、验证方式和涉及的平台。界面调整可附演示截图。
- 触及任务派发、历史查询和市场发布时，覆盖角色上下文隔离、输出可见性及 MCP 模板导入导出的回归场景。
- 项目按 [MIT 许可证](LICENSE) 接收贡献。引入第三方代码或资产时，请注明来源、许可证及需要保留的声明。
