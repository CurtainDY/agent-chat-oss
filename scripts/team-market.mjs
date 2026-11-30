import { createHash, randomUUID, timingSafeEqual } from "node:crypto";
import { mkdir, open, readFile, readdir, rename, stat, unlink } from "node:fs/promises";
import { createServer } from "node:http";
import { join, resolve } from "node:path";

const limit = 128 * 1024;
const kinds = new Set(["skill", "mcp", "knowledge", "talent", "talent-group"]);
const launchers = new Set(["bun", "bunx", "deno", "docker", "node", "npm", "npx", "pnpm", "python",
  "python3", "uv", "uvx", "yarn"]);
const filePattern = /^([a-f0-9]{40})--([A-Za-z0-9_-]{1,160})\.json$/;
const publicToken = process.env.AGENT_CHAT_MARKET_TOKEN;
if (!publicToken || Buffer.byteLength(publicToken) < 16) {
  throw Error("请通过 AGENT_CHAT_MARKET_TOKEN 配置至少 16 字节的团队访问令牌");
}
const storage = resolve(process.argv[2] ?? "market-data");
const port = Number(process.argv[3] ?? "8048");
await mkdir(storage, { recursive: true });
const queued = new Set();
const digest = (bytes) => createHash("sha1").update("blob " + bytes.length + "\0").update(bytes).digest("hex");
const authenticate = (value) => {
  const first = Buffer.from(value ?? "");
  const second = Buffer.from("Bearer " + publicToken);
  return first.length === second.length && timingSafeEqual(first, second);
};
const object = (value) => value && typeof value === "object" && !Array.isArray(value);
const onlyFields = (value, fields) => object(value) && Object.keys(value).every((key) => fields.includes(key));
const nameValid = (name) => typeof name === "string" && name.length && name === name.trim()
  && Buffer.byteLength(name) <= 120 && !/\p{Cc}/u.test(name);

function validateResource(item) {
  if (!onlyFields(item, ["version", "kind", "name", "content"]) || item.version !== 1
      || !["skill", "mcp", "knowledge"].includes(item.kind) || !nameValid(item.name)
      || typeof item.content !== "string" || !item.content.trim() || item.content.includes("\0")) return false;
  if (item.kind !== "mcp") return true;
  const template = JSON.parse(item.content);
  return onlyFields(template, ["transport", "command"]) && ["stdio", "http", "sse"].includes(template.transport)
    && (!Object.hasOwn(template, "command") || (template.transport === "stdio" && launchers.has(template.command)));
}

function validatePacket(packet) {
  if (!["talent", "talent-group"].includes(packet?.kind)) return validateResource(packet);
  if (!onlyFields(packet, ["version", "kind", "name", "roles", "resources"]) || packet.version !== 1
      || !nameValid(packet.name) || !Array.isArray(packet.roles) || !Array.isArray(packet.resources)
      || packet.resources.length > 128 || !packet.resources.every(validateResource)) return false;
  if (packet.kind === "talent" ? packet.roles.length !== 1 : packet.roles.length < 2 || packet.roles.length > 24) return false;
  return packet.roles.every((role) => onlyFields(role, ["name", "description", "instructions", "resources"])
    && nameValid(role.name) && typeof role.description === "string" && role.description.trim()
    && typeof role.instructions === "string" && Array.isArray(role.resources)
    && new Set(role.resources).size === role.resources.length
    && role.resources.every((index) => Number.isInteger(index) && index >= 0 && index < packet.resources.length));
}

async function listing(kind) {
  const directory = join(storage, kind);
  const entries = await readdir(directory, { withFileTypes: true }).catch((error) => {
    if (error.code === "ENOENT") return [];
    throw error;
  });
  return Promise.all(entries.filter((entry) => entry.isFile() && filePattern.test(entry.name)).slice(0, 1000)
    .map(async (entry) => ({
      name: entry.name, type: "file", sha: entry.name.slice(0, 40), size: (await stat(join(directory, entry.name))).size,
    })));
}

async function publish(req, kind, file) {
  const payload = [];
  let size = 0;
  for await (const chunk of req) {
    size += chunk.length;
    if (size > 256 * 1024) return [413, {}];
    payload.push(chunk);
  }
  let bytes;
  const match = filePattern.exec(file);
  try {
    const body = JSON.parse(Buffer.concat(payload).toString("utf8"));
    if (typeof body.content !== "string") return [422, {}];
    bytes = Buffer.from(body.content, "base64");
    if (bytes.length > limit || digest(bytes) !== match[1]) return [422, {}];
    const packet = JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(bytes));
    if (!packet || packet.kind !== kind || Buffer.from(packet.name, "utf8").toString("base64url") !== match[2]
        || !validatePacket(packet)) return [422, {}];
  } catch {
    return [422, {}];
  }
  const directory = join(storage, kind);
  await mkdir(directory, { recursive: true });
  const target = join(directory, file);
  const pending = target + "." + randomUUID() + ".pending";
  if (queued.has(target)) return [409, {}];
  queued.add(target);
  try {
    if (await stat(target).catch((error) => { if (error.code === "ENOENT") return null; throw error; })) return [409, {}];
    const output = await open(pending, "wx", 0o600);
    try { await output.writeFile(bytes); }
    finally { await output.close(); }
    await rename(pending, target);
    return [201, { content: { sha: match[1] } }];
  } finally {
    await unlink(pending).catch(() => {});
    queued.delete(target);
  }
}

async function route(req) {
  if (!authenticate(req.headers.authorization)) return [401, {}];
  if (req.method === "GET" && req.url === "/contents") return [200, []];
  const [, contents, scope, kind, file, extra] = req.url.split("/");
  if (contents === "contents" && scope === "marketplace" && kinds.has(kind) && !extra) {
    if (req.method === "GET" && !file) return [200, await listing(kind)];
    if (!file || !filePattern.test(file)) return [404, {}];
    if (req.method === "PUT") return publish(req, kind, file);
    if (req.method === "GET") {
      const item = (await listing(kind)).find((entry) => entry.name === file);
      return item ? [200, item] : [404, {}];
    }
  }
  if (req.method === "GET" && contents === "git" && scope === "blobs" && /^[a-f0-9]{40}$/.test(kind) && !file) {
    for (const category of kinds) {
      const match = (await listing(category)).find((entry) => entry.sha === kind);
      if (match && match.size <= limit) {
        const bytes = await readFile(join(storage, category, match.name));
        return digest(bytes) === kind ? [200, { sha: kind, encoding: "base64", size: bytes.length,
          content: bytes.toString("base64") }] : [409, {}];
      }
    }
  }
  return [404, {}];
}

const server = createServer({ requestTimeout: 15_000, headersTimeout: 10_000 }, async (req, res) => {
  const [status, data] = await route(req).catch(() => [500, {}]);
  res.writeHead(status, { "Content-Type": "application/json", "Cache-Control": "no-store" });
  res.end(JSON.stringify(data));
});
server.listen(port, "127.0.0.1", () => console.log("Team market listening on " + server.address().port));
