import { spawn } from "node:child_process";
import { mkdir, writeFile } from "node:fs/promises";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("..", import.meta.url));
const bundles = { win32: "nsis", darwin: "app,dmg", linux: "appimage" }[process.platform];
if (!bundles) throw Error("当前平台不支持打包");

const endpoint = process.env.AGENT_CHAT_UPDATE_ENDPOINT;
const key = process.env.AGENT_CHAT_UPDATE_PUBLIC_KEY?.trim();
if (!endpoint || new URL(endpoint).protocol !== "https:" || !key || !process.env.TAURI_SIGNING_PRIVATE_KEY) {
  throw Error("请提供 HTTPS 更新地址、更新公钥和 TAURI_SIGNING_PRIVATE_KEY。");
}

const config = join(root, "src-tauri", "target", "release-runner", "runner.conf.json");
await mkdir(dirname(config), { recursive: true });

const binary = process.env.AGENT_CHAT_TAURI_CLI;
const nodeCli = binary?.endsWith(".js");
const command = nodeCli ? process.execPath : binary || "cargo";
function tauri(args) {
  const commandArgs = nodeCli ? [binary, ...args] : binary ? args : ["tauri", ...args];
  const child = spawn(command, commandArgs, { cwd: root, stdio: "inherit" });
  return new Promise((resolve, reject) => {
    child.once("error", reject);
    child.once("exit", (status) => resolve(status ?? 1));
  });
}

await writeFile(config, JSON.stringify({
  bundle: { active: true, createUpdaterArtifacts: true },
  plugins: { updater: { pubkey: key, requireSignedVersion: true } },
}));
process.exitCode = await tauri(["build", "--config", config, "--bundles", bundles, ...process.argv.slice(2)]);
