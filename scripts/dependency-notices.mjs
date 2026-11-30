import { execFileSync } from "node:child_process";
import { mkdirSync, readFileSync, readdirSync, realpathSync, statSync, writeFileSync } from "node:fs";
import { dirname, isAbsolute, join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("..", import.meta.url));
const output = process.argv[2];
if (!output) throw Error("用法：node scripts/dependency-notices.mjs <输出文件>");
const rust = execFileSync("rustc", ["--version", "--verbose"], { encoding: "utf8" });
const target = rust.match(/^host: (\S+)$/m)?.[1];
if (!target) throw Error("无法识别 Rust 构建目标");

const metadata = JSON.parse(execFileSync("cargo", [
  "metadata", "--locked", "--format-version", "1", "--filter-platform", target,
  "--manifest-path", join(root, "src-tauri", "Cargo.toml"),
], { encoding: "utf8", maxBuffer: 32 * 1024 * 1024 }));
const packages = metadata.packages.filter((pkg) => pkg.source)
  .sort((a, b) => a.name.localeCompare(b.name, "en") || a.version.localeCompare(b.version, "en"));

function originalNotices(pkg) {
  const directory = realpathSync(dirname(pkg.manifest_path));
  const names = readdirSync(directory, { withFileTypes: true })
    .filter((entry) => entry.isFile() && /^(licen[cs]e|copying|copyright|notice|unlicense)(?:$|[._-])/i.test(entry.name))
    .map((entry) => entry.name);
  if (pkg.license_file) names.push(pkg.license_file);
  const notices = [];
  for (const name of [...new Set(names)].sort()) {
    const file = realpathSync(resolve(directory, name));
    const rel = relative(directory, file);
    const info = statSync(file);
    if (!rel || rel.startsWith("..") || isAbsolute(rel) || !info.isFile() || info.size > 1024 * 1024) continue;
    const content = readFileSync(file, "utf8").trim();
    if (content && !content.includes("\0")) notices.push([name, content]);
  }
  return notices;
}

const report = [
  "Agent Chat third-party dependency notices",
  "Rust target: " + target,
  "This inventory includes Cargo packages resolved for the target, including build and test dependencies.",
  "License identifiers and included notices come from the original packages.",
  "Review other bundled system libraries and runtime components separately.",
];
for (const pkg of packages) {
  report.push("", "======== " + pkg.name + " " + pkg.version + " ========");
  report.push("License declared by package: " + (pkg.license ?? "see package notice or source"));
  if (pkg.repository) report.push("Source: " + pkg.repository);
  const notices = originalNotices(pkg);
  for (const [name, content] of notices) report.push("", "--- " + name + " ---", content);
  if (notices.length === 0) report.push("Review the upstream package for the complete license terms.");
}
const destination = resolve(output);
mkdirSync(dirname(destination), { recursive: true });
writeFileSync(destination, report.join("\n") + "\n");
console.log("Wrote notices for " + packages.length + " resolved Cargo packages (" + target + ").");
