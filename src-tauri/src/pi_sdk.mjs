import { createRequire } from "node:module";
import { pathToFileURL } from "node:url";
import { existsSync, readFileSync } from "node:fs";
import { lstat, readFile, realpath, writeFile } from "node:fs/promises";
import { basename, dirname, isAbsolute, join, relative, resolve } from "node:path";

const cwd = process.cwd();
const request = JSON.parse(readFileSync(0, "utf8"));
const emit = (event) => process.stdout.write(JSON.stringify(event) + "\n");
const clients = [];

function locateSdk() {
  const name = "@earendil-works/pi-coding-agent";
  const candidates = [
    process.env.AGENT_CHAT_PI_ROOT,
    process.env.APPDATA && join(process.env.APPDATA, "npm"),
    join(dirname(process.execPath), "..", "lib"),
    dirname(process.execPath), "/usr/local/lib", "/opt/homebrew/lib",
  ];
  for (const base of candidates.filter(Boolean)) {
    const entry = resolve(base, "node_modules", name, "dist", "index.js");
    if (existsSync(entry)) return entry;
  }
  throw Error("找不到 Pi SDK。请安装 @earendil-works/pi-coding-agent，或设置 AGENT_CHAT_PI_ROOT 指向其安装目录的上级（包含 node_modules）。");
}

const schema = (properties) => ({ type: "object", properties, required: Object.keys(properties) });
const string = { type: "string" };
const result = (text) => ({ content: [{ type: "text", text }], details: {} });

async function readSkill(path) {
  const root = await realpath(join(cwd, "skills"));
  const file = await realpath(path.startsWith("skills/") || path.startsWith("skills\\") ? resolve(cwd, path) : resolve(root, path));
  const inside = relative(root, file);
  if (!inside || inside.startsWith("..") || isAbsolute(inside)) throw Error("只能读取本次任务绑定的 Skill 附件");
  const info = await lstat(file);
  if (!info.isFile() || info.size > 256 * 1024) throw Error("Skill 附件不可读取");
  return result(await readFile(file, "utf8"));
}

async function mcpTools(require, servers) {
  if (!servers.length) return [];
  const load = (name) => import(pathToFileURL(require.resolve("@modelcontextprotocol/sdk/client/" + name + ".js")).href);
  const { Client } = await load("index");
  const tools = [];
  for (const [index, server] of servers.entries()) {
    let transport;
    if (server.transport === "stdio") {
      const { StdioClientTransport } = await load("stdio");
      transport = new StdioClientTransport({
        command: server.command, args: server.args ?? [], env: server.env, cwd, stderr: "pipe",
      });
      transport.stderr?.resume();
    } else if (server.transport === "http") {
      const { StreamableHTTPClientTransport } = await load("streamableHttp");
      transport = new StreamableHTTPClientTransport(new URL(server.url), {
        requestInit: { headers: server.headers, redirect: "error" },
      });
    } else {
      throw Error("Pi MCP 支持 stdio 和 Streamable HTTP");
    }
    const client = new Client({ name: "agent-chat", version: "1" });
    clients.push(client);
    await client.connect(transport);
    let cursor;
    do {
      const page = await client.listTools(cursor ? { cursor } : undefined);
      for (const tool of page.tools) {
        tools.push({
          name: ("mcp_" + index + "_" + tool.name.replace(/[^a-zA-Z0-9_-]/g, "_")).slice(0, 64),
          label: tool.name,
          description: tool.description ?? tool.name,
          parameters: tool.inputSchema,
          async execute(_id, params, signal) {
            const response = await client.callTool({ name: tool.name, arguments: params }, undefined, { signal });
            if (response.isError) throw Error("MCP 工具执行失败");
            return response.content ? { content: response.content, details: {} } :
              result(JSON.stringify(response.structuredContent ?? {}));
          },
        });
        if (tools.length >= 128) return tools;
      }
      cursor = page.nextCursor;
    } while (cursor);
  }
  return tools;
}

async function run() {
  const entry = locateSdk();
  const sdk = await import(pathToFileURL(entry).href);
  const options = {};
  if (request.endpoint) {
    options.modelsPath = resolve(cwd, "..", "pi-models.json");
    await writeFile(options.modelsPath, JSON.stringify({ providers: {
      [request.provider]: {
        baseUrl: request.endpoint, api: "openai-completions", apiKey: "AGENT_CHAT_PI_REQUEST_KEY",
        models: [{ id: request.model, name: request.model, reasoning: false, input: ["text"],
          cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
          contextWindow: 32768, maxTokens: 4096 }],
      },
    } }), { flag: "wx" });
    process.env.AGENT_CHAT_PI_REQUEST_KEY = request.key ?? "local";
  }
  const runtime = await sdk.ModelRuntime.create(options);
  if (request.operation === "catalog") {
    const models = request.provider === "openai-codex"
      ? await runtime.getAvailable(request.provider)
      : runtime.getModels(request.provider);
    await runtime.settleCredentialWrites();
    emit({ type: "catalog", models: models.map((model) => model.id) });
    return;
  }
  if (request.key) await runtime.setRuntimeApiKey(request.provider, request.key);
  const model = runtime.getModel(request.provider, request.model);
  if (!model) throw Error("Pi 模型目录没有这个供应商和模型，请检查模型 ID 及本机 Pi 配置。");
  const resourceLoader = {
    getExtensions: () => ({ extensions: [], errors: [], runtime: sdk.createExtensionRuntime() }),
    getSkills: () => ({ skills: [], diagnostics: [] }),
    getPrompts: () => ({ prompts: [], diagnostics: [] }),
    getThemes: () => ({ themes: [], diagnostics: [] }),
    getAgentsFiles: () => ({ agentsFiles: [] }),
    getSystemPrompt: () => "Follow the assigned role and request. Use only the tools and material provided for this run.",
    getSystemPromptSource: () => undefined,
    getAppendSystemPrompt: () => [],
    getAppendSystemPromptSources: () => [],
    extendResources: () => {},
    reload: async () => {},
  };
  const customTools = [];
  let writes = 0;
  if (request.tools) {
    customTools.push(
      { name: "read_skill_attachment", label: "Read skill attachment",
        description: "Read a relative text file under the bound Skill attachments folder.",
        parameters: schema({ path: string }),
        execute: (_id, { path }) => readSkill(path) },
      { name: "write_artifact", label: "Submit file",
        description: "Submit a Markdown, text, CSV, TSV or JSON file to the chat.",
        parameters: schema({ name: string, content: string }),
        async execute(id, { name, content }) {
          if (!/^[\p{L}\p{N}_-][\p{L}\p{N} ._-]{0,100}\.(md|txt|csv|tsv|json)$/iu.test(name) ||
              basename(name) !== name || Buffer.byteLength(content, "utf8") > 512 * 1024 || writes >= 8) {
            throw Error("文件名、类型、大小或数量超出交付限制");
          }
          await writeFile(join(cwd, name), content, { flag: "wx" });
          writes++;
          emit({ type: "tool_call", tool: "write_artifact", callId: id, input: { files: [{ path: name }] } });
          emit({ type: "tool_result", callId: id, status: "completed" });
          return result("已提交 " + name);
        } },
      ...await mcpTools(createRequire(entry), request.servers),
    );
  }
  const { session } = await sdk.createAgentSession({
    cwd, model, modelRuntime: runtime, resourceLoader, tools: customTools.map((tool) => tool.name), customTools,
    sessionManager: sdk.SessionManager.inMemory(cwd),
    settingsManager: sdk.SettingsManager.inMemory({ compaction: { enabled: false } }),
  });
  let last;
  const unsubscribe = session.subscribe((event) => {
    if (event.type === "message_end" && event.message.role === "assistant") {
      last = event.message;
      const usage = last.usage;
      if (usage) emit({ type: "status", phase: "step_end", usage: { inputTokens: usage.input, outputTokens: usage.output } });
    } else if (event.toolName !== "write_artifact") {
      if (event.type === "tool_execution_start")
        emit({ type: "tool_call", tool: event.toolName, callId: event.toolCallId });
      if (event.type === "tool_execution_end")
        emit({ type: "tool_result", callId: event.toolCallId, status: event.isError ? "failed" : "completed" });
    }
  });
  try {
    await session.prompt(request.prompt);
    if (!last || ["error", "aborted"].includes(last.stopReason))
      throw Error(last?.errorMessage || "Pi 没有返回完整回复。");
    emit({ type: "final", text: last.content.filter((item) => item.type === "text").map((item) => item.text).join("\n") });
  } finally {
    unsubscribe();
    session.dispose();
    await runtime.settleCredentialWrites();
  }
}

try {
  await run();
} catch (error) {
  const raw = String(error?.message ?? error);
  const secrets = [request.key, ...(request.servers ?? []).flatMap(
    (server) => [...Object.values(server.headers ?? {}), ...Object.values(server.env ?? {})],
  )].filter((value) => typeof value === "string" && value.length >= 4);
  emit({ type: "error", message: secrets.reduce((message, value) => message.replaceAll(value, "[已隐藏]"), raw) });
  process.exitCode = 1;
} finally {
  await Promise.allSettled(clients.map((client) => client.close()));
}
