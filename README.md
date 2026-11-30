# Agent 群聊

一个用 Rust 和 Tauri 2 构建的多 Agent 协作桌面应用。你可以在同一个项目下组建多个群聊，让使用不同模型的角色一起完成任务。

把目标发给群聊主控后，主控会判断如何分工、派发任务并根据角色回复继续推进。你可以在群里跟进进度，展开查看委派详情，也可以随时停止调度。

## 主要特性

- **项目与群聊**。项目管理工作目录、默认资源和成员。群聊可设置主控、成员昵称和输出可见性。模型、Harness 和资源可按项目成员或群成员独立覆盖。项目任务可手动执行，也可以在客户端打开时每天按本机时间运行。
- **主控调度与任务拓扑**。主控根据角色的调度描述、目标和已有结果选人，按前置依赖分批派发。任务面板支持缩放、查看节点详情与回看变更。运行可以停止、补充材料后继续，或使用仅文字模式。
- **点名及上下文隔离**。输入 `@` 可直接让指定角色回复。每个角色只接收自己的委派、主控选出的原文片段和获准共享的内容。消息支持 Markdown 及输入预览。回复可展示耗时、Token 用量和默认折叠的执行详情。
- **群聊历史与交付文件**。DeepSeekHarness 和 Pi 可通过按次授权的本机 MCP 查询当前群的公开历史。「群聊详情 → 产出文件」可查看角色实际交付的文件，私有交付在对应任务详情里查看。Markdown 和纯文本可以直接预览。
- **多模型与 Harness**。模型配置支持 DeepSeek、MiniMax、Codex 订阅、Anthropic、本机 Ollama 和自定义 Chat Completions 服务。角色单独选择模型和 Harness，项目成员和群成员可以覆盖。默认使用 DeepSeekHarness，也可选择 Pi Coding Agent、Claude Code 或已保存的 DSH 配置。模型页可临时选择 Harness 测试连接和查询目录。DSH 和 Pi 的 Codex 授权分别管理，Claude Code 使用 Anthropic API Key。
- **资源导入与市场**。可以从本机发现或导入 Skill 和 MCP，并为角色绑定知识库。在 GitHub 资源库或团队市场中，可预览和分享资源、单个角色「人才」，或将 2 至 24 个角色和关联资源打包为「人才组」。安装时可选择本地模型及项目。MCP 连接地址、参数和凭据留在本机。
- **客户端更新**。配置签名分发源后，客户端会验证更新包并等待当前任务结束后安装。也可以查看 Git 标签和发布页。macOS 的入口在应用菜单，Windows 和 Linux 的入口在侧栏底部。

## 使用案例

以下案例均使用虚构内容。

### 短视频制作《灯塔寄来的光》

给主控一次制作目标。分镜师和视觉设计并行编写三镜头字幕与色板，视频质检在它们交付后核对镜头与时长。群聊运行使用 MiniMax M3.1 Flash 和 Pi。最后，独立的本地渲染器按字幕和色板生成约 9 秒的竖屏动画。

![短视频制作群聊与任务拓扑](docs/images/short-video-workflow.png)

[查看短片 WebM](docs/images/lighthouse-short.webm)

### 版本发布验收

把「审查变更、核对回归测试、整理版本说明」一次发给主控。主控并行委派给代码审查员、测试工程师和发布记录员。公开的检查结果进入群聊，内部发布说明仅主控可见。任务面板显示每个角色的进度。

![发布验收群聊与并行任务面板](docs/images/release-review.png)

### 十二人狼人杀

只发一次开局要求，由主持人分发身份和胜利条件、公布发言顺序、逐个点名并组织投票。玩家收到各自的私有委派，也能根据群内已公开的发言作出判断。

![狼人杀群聊中的公开发言、私有委派记录与十二位玩家](docs/images/werewolf-chat.png)

### 通过市场共享资源

把常用 Skill、MCP 模板和知识条目发布到团队的 GitHub 资源仓库。其他成员可以先预览，再下载到本地资源库。MCP 下载后补齐本机连接配置，再绑定到需要使用的角色。

![资源市场中的 MCP 模板与下载前预览](docs/images/resource-market.png)

## 快速开始

当前主要面向 Windows。准备 Rust MSVC 工具链、Visual Studio C++ Build Tools、WebView2，以及支持 `headless --json` 的 DeepSeekHarness。默认通过 PATH 查找 DSH，也可以将 `AGENT_CHAT_DSH_ENTRY` 指向本机 DSH 的 Node.js 入口。

```powershell
cargo run --manifest-path src-tauri/Cargo.toml
```

在 macOS 上，安装 Rust 和 Xcode Command Line Tools 后，可以用 `cargo build --locked --manifest-path src-tauri/Cargo.toml` 编译，或用上面的 `cargo run` 启动。应用图标随源码提供。

Linux 使用同一条 Cargo 命令，先安装 [Tauri 的 Linux 系统依赖](https://v2.tauri.app/start/prerequisites/#linux)，包括 WebKitGTK 4.1。

打开应用后，先在「工作区管理」配置模型并测试连接。创建角色时分别选择模型和 Harness，然后创建项目和群聊、指定主控并发送任务。

使用 Pi 或通过自定义接口拉取模型目录需要 Node.js。安装 Pi SDK 和 MCP SDK 后，在角色的 Harness 中选择 Pi。模型表单里的测试 Harness 可用于检查连接和拉取模型目录。若安装在自定义目录，设置 `AGENT_CHAT_PI_ROOT` 指向包含 `node_modules` 的目录。Pi 的 Codex 订阅在本机 Pi 中通过 `/login` 授权。

```powershell
npm install -g @earendil-works/pi-coding-agent @modelcontextprotocol/sdk
```

使用 Claude Code 时，安装 Claude Agent SDK，创建 Anthropic 模型，在角色的 Harness 中选择 Claude Code，并为客户端进程设置 `ANTHROPIC_API_KEY`。模型可填写 `sonnet`、`opus`、`haiku` 或具体模型 ID。自定义安装目录可通过 `AGENT_CHAT_CLAUDE_ROOT` 指定，目录中须包含 `node_modules`。

```powershell
npm install -g @anthropic-ai/claude-agent-sdk@^0.3.332 zod
```

## 团队市场与发布打包

- 本机团队市场使用 `node scripts/team-market.mjs <存储目录> <端口>` 启动。启动前通过 `AGENT_CHAT_MARKET_TOKEN` 设置访问令牌，客户端在「市场 → 配置」填入地址和令牌。供团队访问时，在服务前配置 HTTPS 反向代理。
- 签名打包使用 Tauri CLI 和 `node scripts/package-runner.mjs`。通过构建环境传入 `AGENT_CHAT_UPDATE_ENDPOINT`、`AGENT_CHAT_UPDATE_PUBLIC_KEY` 和 `TAURI_SIGNING_PRIVATE_KEY`。Runner 仅在本机生成安装包及签名产物，正式分发端点由发布环境配置。

## 许可证与参与

项目按 [MIT 许可证](LICENSE) 发布。[贡献指南](CONTRIBUTING.md) 提供本地验证命令，[发布指南](docs/RELEASE.md) 说明签名和发布流程。

使用模型、MCP 或市场前可查阅 [数据与隐私](docs/PRIVACY.md)。发现漏洞请参考 [安全报告流程](SECURITY.md)。[第三方组件](docs/THIRD_PARTY.md) 和 [更新记录](CHANGELOG.md) 随源码维护。
