import { execFileSync } from "node:child_process";
import { staticRuntimeEnv } from "./windows-runtime.mjs";
import { copyFileSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { readPeInformation, sha256 } from "./release-artifacts.mjs";
import { releaseChannel } from "./release-version.mjs";

const root = resolve(import.meta.dirname, "..");
const windows = join(root, "src-tauri/windows");
const target = "x86_64-pc-windows-msvc";
const installerTarget = join(root, "native/target/installer");
const files = [
  ["fstty.exe", "FsTTY"],
  ["fstty-broker.exe", "FsTTY Broker"],
];

function numericVersion(version) {
  releaseChannel(version);
  const core = version.split("-")[0];
  if (core.split(".").some(part => Number(part) > 65535)) {
    throw new Error("Windows 版本字段超出范围");
  }
  return core + ".0";
}

// All NSIS paths are fixed relative names. The two disabled WebView inputs
// intentionally point to absent files so an accidental dependency fails compilation.
export function renderNativeInstaller(version) {
  const fields = {
    additional_plugins_path: "no-tauri-plugins",
    webview2_bootstrapper_path: "no-webview-bootstrapper.exe",
    installer_hooks: "broker-hooks.nsh",
    installer_icon: "icon.ico",
    uninstaller_icon: "icon.ico",
    main_binary_path: "fstty.exe",
    out_file: `FsTTY_${version}_x64-setup.exe`,
    version_with_build: numericVersion(version),
    version,
  };
  const body = readFileSync(join(windows, "installer.nsi"), "utf8").replace(/^\uFEFF/, "")
    .replace(/\{\{(\w+)\}\}/g, (_, name) => {
      if (!Object.hasOwn(fields, name)) throw new Error(`未知安装模板字段 ${name}`);
      return fields[name];
    });
  return "\uFEFF!define FSTTY_NATIVE_DESKTOP\n" + body;
}

export function validateImage(bytes, info, filename, version) {
  const product = files.find(([name]) => name === filename)?.[1];
  const offset = bytes.length >= 64 ? bytes.readUInt32LE(60) : 0;
  if (offset < 64 || offset + 26 > bytes.length || bytes.readUInt16LE(0) !== 0x5a4d
    || bytes.readUInt32LE(offset) !== 0x4550 || bytes.readUInt16LE(offset + 4) !== 0x8664
    || bytes.readUInt16LE(offset + 24) !== 0x20b || (bytes.readUInt16LE(offset + 22) & 0x2002) !== 2) {
    throw new Error(`${filename} 不是 Windows x64 可执行程序`);
  }
  if (!product || info.ProductName !== product || info.OriginalFilename !== filename
    || info.ProductVersion !== version || info.NumericVersion !== numericVersion(version)) {
    throw new Error(`${filename} 产品或版本不匹配`);
  }
}

function requireBuildProfile(profile) {
  if (!["debug", "release"].includes(profile)) throw new Error("请选择 debug 或 release");
  if (process.platform !== "win32") throw new Error("需要 Windows x64 构建环境");
}

// The installer starts both executables on machines without the VC++ redistributable.
export function buildNativePayloads(profile) {
  requireBuildProfile(profile);
  const env = staticRuntimeEnv(installerTarget);
  for (const [manifest, binary, args] of [
    ["src-tauri/Cargo.toml", "fstty-broker", ["-p", "fstty-broker"]],
    ["native/Cargo.toml", "fstty-native", []],
  ]) {
    execFileSync("cargo", [
      "build", "--manifest-path", manifest, "--locked", "--target", target,
      ...args, "--bin", binary, ...(profile === "release" ? ["--release"] : []),
    ], { cwd: root, env, stdio: "inherit", windowsHide: true });
  }
}

// Prepare isolated inputs only. No compiler, installer, service or updater is launched.
export function prepareNativeInstaller(profile) {
  requireBuildProfile(profile);
  const sourceDirectory = join(installerTarget, target, profile);
  const version = JSON.parse(readFileSync(join(root, "package.json"), "utf8")).version;
  const script = renderNativeInstaller(version);
  const directory = mkdtempSync(join(tmpdir(), "fstty-native-nsis-"));
  try {
    const inputs = [
      ["fstty.exe", join(sourceDirectory, "fstty-native.exe")],
      ["fstty-broker.exe", join(sourceDirectory, "fstty-broker.exe")],
      ["broker-hooks.nsh", join(windows, "broker-hooks.nsh")],
      ["wizard-focus.nsh", join(windows, "wizard-focus.nsh")],
      ["icon.ico", join(root, "src-tauri/icons/icon.ico")],
    ];
    const hashes = {};
    for (const [name, source] of inputs) {
      const target = join(directory, name);
      copyFileSync(source, target);
      const bytes = readFileSync(target);
      if (name.endsWith(".exe")) validateImage(bytes, readPeInformation(target), name, version);
      hashes[name] = sha256(bytes);
    }
    writeFileSync(join(directory, "installer.nsi"), script);
    hashes["installer.nsi"] = sha256(script);
    const report = { version, profile, architecture: "x64", sha256: hashes };
    writeFileSync(join(directory, "inputs.json"), JSON.stringify(report, null, 2) + "\n");
    return directory;
  } catch (error) {
    rmSync(directory, { recursive: true, force: true });
    throw error;
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  const build = process.argv[2] === "--build";
  const index = build ? 3 : 2;
  if (process.argv.length > index + 1) throw new Error("用法：native-installer.mjs [--build] [debug|release]");
  const profile = process.argv[index] ?? "debug";
  if (build) buildNativePayloads(profile);
  else console.log(prepareNativeInstaller(profile));
}
