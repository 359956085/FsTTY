import { spawnSync } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const options = new Set(process.argv.slice(2));
if ([...options].some((value) => !["--native", "--offline"].includes(value))) {
  throw new Error("Expected --native and/or --offline");
}
const native = options.has("--native");
const args = ["tree", "--color", "never", "--manifest-path", path.join(root, native ? "native/Cargo.toml" : "src-tauri/Cargo.toml"), "--locked", "--edges", "normal,build", "--prefix", "none", "--format", "{p}"];
if (!native) args.push("-p", "fstty", "--no-default-features");
if (options.has("--offline")) args.push("--offline");
const result = spawnSync("cargo", args, { cwd: root, encoding: "utf8" });
if (result.error) throw result.error;
if (result.status !== 0) {
  process.stderr.write(result.stderr || result.stdout);
  process.exit(result.status ?? 1);
}
const packages = [...new Set(result.stdout.split(/\r?\n/u).map((line) => line.match(/^([A-Za-z0-9_-]+) v/u)?.[1]).filter(Boolean))];
if (!packages.includes(native ? "fstty-native" : "fstty")) throw new Error("Cargo returned no root dependency graph");
const forbidden = packages.filter((name) => /^(?:tauri(?:-|$)|wry$|webview2(?:-|$))/u.test(name) || (!native && /^(?:slint(?:-|$)|i-slint-)/u.test(name)));
if (forbidden.length) throw new Error("UI framework crossed the backend boundary: " + forbidden.join(", "));
process.stdout.write((native ? "Native" : "Backend") + " normal/build dependency graph passed (" + packages.length + " package names).\n");
