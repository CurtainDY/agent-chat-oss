# 第三方组件

项目代码使用 [MIT 许可证](../LICENSE)。第三方组件适用各自的许可证和服务条款。

桌面客户端使用 Rust 生态中的 Tauri、Tokio、Serde 等依赖，完整锁定版本见 [Cargo.lock](../src-tauri/Cargo.lock)。签名打包工作流会生成目标平台的 `THIRD-PARTY-LICENSES.txt`，包含 Cargo 包的许可证声明和原始许可文件。分发安装包时，同时核对随包分发的系统库和运行时。

可以在目标系统单独生成该清单：

```sh
node scripts/dependency-notices.mjs src-tauri/target/THIRD-PARTY-LICENSES.txt
```

DeepSeekHarness、Pi Coding Agent 和 Claude Agent SDK 通过用户本机安装或环境配置启用。当前打包脚本打包本项目的客户端和更新产物。若后续把外部运行时、预构建二进制、字体或模型随包分发，应单独核对其分发许可和署名要求。

- [Tauri](https://github.com/tauri-apps/tauri)
- [DeepSeekHarness](https://github.com/deepseek-ai/deepseek-harness)
- [Pi Coding Agent](https://github.com/earendil-works/pi)
- [Claude Agent SDK](https://github.com/anthropics/claude-agent-sdk-typescript)
