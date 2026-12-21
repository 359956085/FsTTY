import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, writeFileSync, copyFileSync } from "node:fs";
import { createHash } from "node:crypto";
import os from "node:os";
import { fileURLToPath } from "node:url";
import path from "node:path";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const [action = "check", ...options] = process.argv.slice(2);
const commands = new Set(["check", "build", "run", "smoke", "clippy", "test"]);
if (!commands.has(action)) throw new Error("Expected check, build, run, smoke, clippy, or test");
const flags = new Map();
for (let index = 0; index < options.length; index += 1) {
  const flag = options[index];
  if (flag === "--offline") {
    flags.set(flag, true);
  } else if (["--sdk-dir", "--data-dir"].includes(flag) && options[index + 1]) {
    flags.set(flag, options[++index]);
  } else {
    throw new Error(`Unknown or incomplete option ${flag}`);
  }
}

const args = [];
let manifest = path.join(root, "native", "Cargo.toml");
if (flags.has("--sdk-dir")) {
  const sdk = path.resolve(String(flags.get("--sdk-dir")));
  let content = readFileSync(manifest, "utf8");
  content = content.replace('path = "../src-tauri"', `path = ${JSON.stringify(path.join(root, "src-tauri"))}`);
  content = content.replace('path = "../src-tauri/core"', `path = ${JSON.stringify(path.join(root, "src-tauri", "core"))}`);
  content = content.replace('path = "../src-tauri/broker"', `path = ${JSON.stringify(path.join(root, "src-tauri", "broker"))}`);
  content = content.replace("publish = false", `publish = false\nbuild = ${JSON.stringify(path.join(root, "native", "build.rs"))}`);
  content += `\n[[bin]]\nname = "fstty-native"\npath = ${JSON.stringify(path.join(root, "native", "src", "main.rs"))}\n`;
  for (const [name, directory] of [
    ["slint-term", "view"],
    ["slint-term-core", "core"],
    ["slint-term-transport", "transport"],
  ]) {
    const source = path.join(sdk, "crates", directory);
    if (!existsSync(path.join(source, "Cargo.toml"))) throw new Error(`SDK crate is missing at ${source}`);
    {
      const line = new RegExp(`^${name} = .*?$\n?`, "m");
      content = content.replace(line, `${name} = { path = ${JSON.stringify(source)}, default-features = false }\n`);
    }
  }
  const revision = spawnSync("git", ["-C", sdk, "rev-parse", "HEAD"], { encoding: "utf8" });
  if (revision.status !== 0) throw new Error("Unable to identify the local SDK revision");
  console.log(`Local SDK override at ${revision.stdout.trim()}`);
  const identity = createHash("sha256").update(content).digest("hex").slice(0, 16);
  const workspace = path.join(os.tmpdir(), `fstty-native-local-${identity}`);
  mkdirSync(workspace, { recursive: true });
  manifest = path.join(workspace, "Cargo.toml");
  if (!existsSync(manifest) || readFileSync(manifest, "utf8") !== content) writeFileSync(manifest, content);
  const lock = path.join(workspace, "Cargo.lock");
  if (!existsSync(lock)) copyFileSync(path.join(root, "native", "Cargo.lock"), lock);
  console.log(`Local build metadata at ${workspace}`);
}
args.push(action === "run" || action === "smoke" ? "run" : action);
args.push("--manifest-path", manifest);
if (flags.has("--sdk-dir")) args.push("--features", "sdk-next");
else args.push("--locked");
if (flags.has("--offline")) args.push("--offline");
if (action === "clippy") args.push("--all-targets", "--", "-D", "warnings");
if (action === "run" || action === "smoke") {
  const directory = flags.get("--data-dir");
  if (!directory) throw new Error("--data-dir must name an isolated acceptance directory");
  args.push("--", "--data-dir", path.resolve(String(directory)));
  if (action === "smoke") args.push("--smoke-local");
}
const result = spawnSync("cargo", args, {
  cwd: root, stdio: "inherit",
  env: {
    ...process.env,
    CARGO_TARGET_DIR: path.join(root, "native", "target"),
    FSTTY_NATIVE_UI: path.join(root, "native", "ui", "main.slint"),
  },
});
if (result.error) throw result.error;
process.exit(result.status ?? 1);
