import { execFileSync } from "node:child_process";
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { prepareNativeInstaller } from "./native-installer.mjs";
import { sha256 } from "./release-artifacts.mjs";
import { releaseChannel } from "./release-version.mjs";

const scripts = import.meta.dirname;

function collectLicenses(directory) {
  const root = resolve(scripts, "..");
  const { packages } = JSON.parse(execFileSync("cargo", [
    "metadata", "--format-version", "1", "--offline", "--locked", "--manifest-path",
    "native/Cargo.toml", "--filter-platform", "x86_64-pc-windows-msvc",
  ], { cwd: root, windowsHide: true, encoding: "utf8", maxBuffer: 32 * 1024 * 1024 }));
  const crate = name => dirname(packages.find(item => item.name === name).manifest_path);
  const slint = join(crate("slint"), "LICENSES");
  const sdk = crate("slint-term");
  const sources = {
    "FsTTY.txt": join(root, "LICENSE"),
    "JetBrains-Mono-OFL.txt": join(root, "src/assets/fonts/jetbrains-mono/OFL.txt"),
    "Clink.txt": join(root, "src-tauri/vendor/clink-1.9.34/LICENSE"),
    "slint-term-MIT.txt": join(sdk, "LICENSE-MIT"),
    "slint-term-Apache.txt": join(sdk, "LICENSE-APACHE"),
  };
  for (const name of ["GPL-3.0-only.txt", "LicenseRef-Slint-Royalty-free-2.0.md", "LicenseRef-Slint-Software-3.0.md"]) {
    sources[name] = join(slint, name);
  }
  mkdirSync(join(directory, "licenses"));
  return Object.entries(sources).map(([name, file]) => {
    const data = readFileSync(file);
    writeFileSync(join(directory, "licenses", name), data);
    return `${sha256(data)}  licenses/${name}\n`;
  }).join("");
}

function mapping(host, guest, readOnly) {
  const path = host.replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll(">", "&gt;");
  return `    <MappedFolder>
      <HostFolder>${path}</HostFolder>
      <SandboxFolder>C:\\${guest}</SandboxFolder>
      <ReadOnly>${readOnly}</ReadOnly>
    </MappedFolder>`;
}

export function sandboxConfig(directory, manual) {
  const folders = [mapping(join(directory, "payload"), "FsTTYInput", true)];
  if (!manual) folders.push(mapping(join(directory, "report"), "FsTTYReport", false));
  return `<Configuration>
  <Networking>Disable</Networking>
  <ClipboardRedirection>Disable</ClipboardRedirection>
  <MappedFolders>
${folders.join("\n")}
  </MappedFolders>
  <LogonCommand>
    <Command>powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File C:\\FsTTYInput\\test-native-sandbox.ps1${manual ? " -Manual" : ""}</Command>
  </LogonCommand>
</Configuration>
`;
}

// Share only the installer, verifier scripts and manifest from this Debug build.
export function stageSandbox(inputs) {
  const { version, profile, architecture, sha256: hashes } = JSON.parse(readFileSync(join(inputs, "inputs.json"), "utf8"));
  releaseChannel(version);
  if (profile !== "debug" || architecture !== "x64") throw new Error("仅接受 x64 Debug 安装输入");
  for (const file of ["fstty.exe", "fstty-broker.exe", "installer.nsi", "wizard-focus.nsh", "broker-hooks.nsh", "icon.ico"]) {
    if (sha256(readFileSync(join(inputs, file))) !== hashes[file]) throw new Error(`安装输入校验失败 ${file}`);
  }
  const installer = `FsTTY_${version}_x64-setup.exe`;
  const directory = mkdtempSync(join(tmpdir(), "fstty-native-sandbox-"));
  const payload = join(directory, "payload");
  mkdirSync(payload);
  mkdirSync(join(directory, "report"));
  copyFileSync(join(inputs, installer), join(payload, installer));
  const verifier = "test-windows-installation.ps1";
  for (const script of [verifier, "test-native-sandbox.ps1"]) {
    // Windows PowerShell 5.1 treats UTF-8 without BOM as the system code page.
    const source = readFileSync(join(scripts, script), "utf8").replace(/^\uFEFF/, "");
    writeFileSync(join(payload, script), "\uFEFF" + source);
  }
  const digest = name => sha256(readFileSync(join(payload, name)));
  const manifest = { version, profile, architecture, sha256: hashes, setup: digest(installer), verifier: digest(verifier) };
  writeFileSync(join(payload, "package.json"), JSON.stringify(manifest, null, 2) + "\n");
  const files = [installer, verifier, "test-native-sandbox.ps1", "package.json"];
  writeFileSync(join(directory, "SHA256SUMS.txt"), files.map(name => `${digest(name)}  payload/${name}\n`).join("") + collectLicenses(directory));
  writeFileSync(join(directory, "verify.wsb"), sandboxConfig(directory, false));
  writeFileSync(join(directory, "manual.wsb"), sandboxConfig(directory, true));
  return directory;
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  const nsis = join(process.env.LOCALAPPDATA, "tauri", "NSIS");
  const inputs = prepareNativeInstaller("debug");
  execFileSync(join(nsis, "makensis.exe"), ["/V2", "installer.nsi"], {
    cwd: inputs, env: { ...process.env, NSISDIR: nsis }, windowsHide: true, stdio: "inherit",
  });
  console.log(stageSandbox(inputs));
}
