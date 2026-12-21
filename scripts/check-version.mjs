import fs from "node:fs";
import path from "node:path";
import { releaseChannel } from "./release-version.mjs";
import { extractVersionReleaseNotes } from "./extract-release-notes.mjs";

const projectRoot = path.resolve(import.meta.dirname, "..");

function readJson(relativePath) {
  return JSON.parse(fs.readFileSync(path.join(projectRoot, relativePath), "utf8"));
}

function readVersion(relativePath, pattern) {
  const content = fs.readFileSync(path.join(projectRoot, relativePath), "utf8");
  const match = content.match(pattern);
  if (!match) {
    throw new Error(`未找到 ${relativePath} 中的版本号`);
  }
  return match[1];
}

function lockedVersion(file, name) {
  return readVersion(file, new RegExp(String.raw`\[\[package\]\]\s+name\s*=\s*"${name}"\s+version\s*=\s*"([^"]+)"`));
}

const packageLock = readJson("package-lock.json");
const tauriConfig = readJson("src-tauri/tauri.conf.json");
const versions = {
  packageJson: readJson("package.json").version,
  packageLock: packageLock.version ?? null,
  packageLockRoot: packageLock.packages?.[""]?.version ?? null,
  cargo: readVersion("src-tauri/Cargo.toml", /^version\s*=\s*"([^"]+)"/m),
  broker: readVersion("src-tauri/broker/Cargo.toml", /^version\s*=\s*"([^"]+)"/m),
  network: readVersion("src-tauri/network/Cargo.toml", /^version\s*=\s*"([^"]+)"/m),
  core: readVersion("src-tauri/core/Cargo.toml", /^version\s*=\s*"([^"]+)"/m),
  native: readVersion("native/Cargo.toml", /^version\s*=\s*"([^"]+)"/m),
  cargoLock: lockedVersion("src-tauri/Cargo.lock", "fstty"),
  brokerLock: lockedVersion("src-tauri/Cargo.lock", "fstty-broker"),
  networkLock: lockedVersion("src-tauri/Cargo.lock", "fstty-network"),
  coreLock: lockedVersion("src-tauri/Cargo.lock", "fstty-core"),
  nativeLock: lockedVersion("native/Cargo.lock", "fstty-native"),
  nativeBackendLock: lockedVersion("native/Cargo.lock", "fstty"),
  nativeBrokerLock: lockedVersion("native/Cargo.lock", "fstty-broker"),
  nativeCoreLock: lockedVersion("native/Cargo.lock", "fstty-core"),
  nativeNetworkLock: lockedVersion("native/Cargo.lock", "fstty-network"),
  tauri: tauriConfig.version,
};

function validateUpdaterPublicKey(value) {
  if (typeof value !== "string" || !value || /[\r\n]/.test(value)
      || !/^(?:[A-Za-z0-9+/]{4})*(?:[A-Za-z0-9+/]{2}==|[A-Za-z0-9+/]{3}=)?$/.test(value)) {
    throw new Error("Tauri 更新公钥必须是非空的单行 Base64");
  }
  const decodedBytes = Buffer.from(value, "base64");
  if (decodedBytes.toString("base64") !== value) {
    throw new Error("Tauri 更新公钥 Base64 编码无效");
  }
  const lines = decodedBytes.toString("utf8").trimEnd().split("\n");
  const keyBytes = lines.length === 2 && /^[A-Za-z0-9+/]+={0,2}$/.test(lines[1])
    ? Buffer.from(lines[1], "base64")
    : null;
  if (!/^untrusted comment: minisign public key: [A-F0-9]{16}$/.test(lines[0] ?? "")
      || keyBytes?.length !== 42 || keyBytes[0] !== 0x45 || keyBytes[1] !== 0x64) {
    throw new Error("Tauri 更新公钥不是有效的 minisign Ed25519 公钥");
  }
}

validateUpdaterPublicKey(tauriConfig.plugins?.updater?.pubkey);

releaseChannel(versions.packageJson);
if (process.argv.includes("--release")) {
  const badge = /badge\/version-(\d+\.\d+\.\d+(?:(?:--|-|%2D)beta\.[1-9]\d*)?)-[A-Za-z0-9]+(?=[?)/]|$)/;
  versions.readme = readVersion("README.md", badge).replace(/--|%2D/g, "-");
  versions.readmeEnglish = readVersion("README.en-US.md", badge).replace(/--|%2D/g, "-");
  extractVersionReleaseNotes(fs.readFileSync(path.join(projectRoot, "CHANGELOG.md"), "utf8"), `v${versions.packageJson}`);
}
const uniqueVersions = new Set(Object.values(versions));
if (uniqueVersions.size !== 1) {
  console.error("版本一致性检查失败：" + JSON.stringify(versions));
  process.exitCode = 1;
} else {
  console.log(`版本一致：${[...uniqueVersions][0]}`);
}
