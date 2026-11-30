import { createRequire } from "node:module";
import { existsSync, readFileSync } from "node:fs";
import { lstat, readFile, realpath, writeFile } from "node:fs/promises";
import { dirname, isAbsolute, join, relative, resolve } from "node:path";
import { pathToFileURL } from "node:url";

const request = JSON.parse(readFileSync(0, "utf8"));
const cwd = process.cwd();
const emit = (event) => process.stdout.write(JSON.stringify(event) + "\n");
const localServer = "chat_files";
const artifactTool = "mcp__" + localServer + "__write_artifact";

function sdkEntry() {
  const candidates = [
    process.env.AGENT_CHAT_CLAUDE_ROOT,
    process.env.APPDATA && join(process.env.APPDATA, "npm"),
    dirname(process.execPath), join(dirname(process.execPath), "..", "lib"),
    "/usr/local/lib", "/opt/homebrew/lib",
  ];
  for (const base of candidates.filter(Boolean)) {
    const entry = resolve(base, "node_modules/@anthropic-ai/claude-agent-sdk/sdk.mjs");
    if (!existsSync(entry)) continue;
    const { version } = JSON.parse(readFileSync(join(dirname(entry), "package.json"), "utf8"));
    const [major, minor, patch] = version.split(".").map(Number);
    // Use the verified SDK's stdin delivery of MCP headers and environment variables.
    if (major > 0 || (major === 0 && (minor > 3 || (minor === 3 && patch >= 332)))) return entry;
    throw Error("Claude Agent SDK 版本过旧。请升级到 0.3.332 或更高版本。");
  }
  throw Error("找不到 Claude Agent SDK。请安装 @anthropic-ai/claude-agent-sdk 和 zod，或设置 AGENT_CHAT_CLAUDE_ROOT。");
}

function mcpServer(server) {
  if (server.transport === "stdio") {
    return { type: "stdio", command: server.command, args: server.args, env: server.env };
  }
  if (server.transport === "http" || server.transport === "sse") {
    return { type: server.transport, url: server.url, headers: server.headers };
  }
  throw Error("Claude Code 收到了无效的 MCP 类型");
}

const reply = (text, isError = false) => ({ content: [{ type: "text", text }], isError });

function createFileServer(sdk, z, files) {
  return sdk.createSdkMcpServer({ name: localServer, tools: [
    sdk.tool("read_skill_attachment", "读取本次任务绑定的 Skill 文本附件", { path: z.string() }, async ({ path }) => {
      try {
        const root = await realpath(join(cwd, "skills"));
        const candidate = await realpath(/^skills[/\\]/.test(path) ? resolve(cwd, path) : resolve(root, path));
        const inside = relative(root, candidate);
        const info = await lstat(candidate);
        if (!inside || inside.startsWith("..") || isAbsolute(inside) || !info.isFile() || info.size > 256 * 1024) {
          return reply("附件不在本次任务范围内，或超过 256 KB", true);
        }
        return reply(await readFile(candidate, "utf8"));
      } catch {
        return reply("找不到可读的 Skill 附件", true);
      }
    }),
    sdk.tool("write_artifact", "提交 Markdown、文本、CSV、TSV 或 JSON 文件",
      { name: z.string(), content: z.string() }, async ({ name, content }) => {
        if (!/^[\p{L}\p{N}_-][\p{L}\p{N} ._-]{0,100}\.(md|txt|csv|tsv|json)$/iu.test(name) ||
            /^(con|prn|aux|nul|com[1-9]|lpt[1-9])\./i.test(name) ||
            Buffer.byteLength(content, "utf8") > 512 * 1024 || files.size >= 8 || files.has(name)) {
          return reply("文件名、类型、大小或数量超出交付限制", true);
        }
        files.add(name);
        try {
          await writeFile(join(cwd, name), content, { flag: "wx" });
          return reply("已提交 " + name);
        } catch {
          files.delete(name);
          return reply("文件已存在或无法写入", true);
        }
      }),
  ] });
}

async function run() {
  const entry = sdkEntry();
  const sdk = await import(pathToFileURL(entry).href);
  const servers = {};
  const files = new Set();
  if (request.tools) {
    const { z } = createRequire(entry)("zod");
    request.servers.forEach((server, index) => {
      servers["chat_resource_" + index] = mcpServer(server);
    });
    servers[localServer] = createFileServer(sdk, z, files);
  }
  const artifacts = new Map();
  const session = sdk.query({ prompt: request.prompt, options: {
    cwd, model: request.model,
    settingSources: [], tools: [], strictMcpConfig: true, persistSession: false,
    disableSlashCommands: true, permissionMode: "dontAsk", maxTurns: 24,
    mcpServers: servers, mcpServersDelivery: "initialize",
    allowedTools: Object.keys(servers).map((name) => "mcp__" + name + "__*"),
    ...(request.tools ? {} : { disallowedTools: ["*"] }),
    systemPrompt: "Follow the assigned role and request. Use only the tools and material provided for this run.",
  } });
  try {
    for await (const event of session) {
      if (event.type === "assistant") {
        for (const item of event.message.content) {
          if (item.type !== "tool_use") continue;
          if (item.name === artifactTool) {
            artifacts.set(item.id, item.input?.name);
            emit({ type: "tool_call", tool: "write_artifact", callId: item.id,
              input: { files: [{ path: item.input?.name }] } });
          } else {
            emit({ type: "tool_call", tool: item.name, callId: item.id });
          }
        }
      } else if (event.type === "user" && Array.isArray(event.message.content)) {
        for (const item of event.message.content) {
          if (item.type !== "tool_result") continue;
          const completed = !item.is_error &&
            (!artifacts.has(item.tool_use_id) || files.has(artifacts.get(item.tool_use_id)));
          emit({ type: "tool_result", callId: item.tool_use_id, status: completed ? "completed" : "failed" });
        }
      } else if (event.type === "result") {
        if (event.subtype !== "success" || event.is_error) {
          throw Error((event.errors ?? []).join(" · ") || event.result || "Claude Code 运行失败");
        }
        const usage = event.usage;
        if (usage) emit({ type: "status", phase: "step_end",
          usage: { inputTokens: usage.input_tokens, outputTokens: usage.output_tokens } });
        emit({ type: "final", text: event.result });
        return;
      }
    }
    throw Error("Claude Code 已退出，未返回运行结果");
  } finally {
    session.close();
  }
}

try {
  await run();
} catch (error) {
  const secrets = [process.env.ANTHROPIC_API_KEY, ...request.servers.flatMap(
    (server) => [...Object.values(server.env ?? {}), ...Object.values(server.headers ?? {})],
  )].filter((value) => typeof value === "string" && value.length >= 4);
  const message = secrets.reduce((text, value) => text.replaceAll(value, "[已隐藏]"), String(error?.message ?? error));
  emit({ type: "error", message: message.slice(0, 500) });
  process.exitCode = 1;
}
