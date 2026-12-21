import { spawnSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { describe, expect, it } from "vitest";
import { sandboxConfig, stageSandbox } from "./native-sandbox.mjs";
import { staticRuntimeEnv } from "./windows-runtime.mjs";
import { sha256 } from "./release-artifacts.mjs";

describe("原生离线验收", () => {
  it("静态链接仅用于安装构建，保留调用者带空格的编码参数", () => {
    const env = { CARGO_TARGET_DIR: "dev", CARGO_ENCODED_RUSTFLAGS: "-C\x1flink-arg=C:\\Program Files\\test" };
    const build = staticRuntimeEnv("installer", env);
    expect(build.CARGO_TARGET_DIR).toBe("installer");
    expect(build.CARGO_ENCODED_RUSTFLAGS.split("\x1f")).toEqual([
      "-C", "link-arg=C:\\Program Files\\test", "-C", "target-feature=+crt-static",
    ]);
    expect(env.CARGO_TARGET_DIR).toBe("dev");
    expect(env.CARGO_ENCODED_RUSTFLAGS).not.toContain("crt-static");
    expect(staticRuntimeEnv("installer", { RUSTFLAGS: "-C debuginfo=1" })
      .CARGO_ENCODED_RUSTFLAGS.split("\x1f")).toEqual(["-C", "debuginfo=1", "-C", "target-feature=+crt-static"]);
  });

  it.each([true, false])("独立沙盒网络、剪贴板和映射边界 manual=%s", manual => {
    const root = resolve(tmpdir(), "安装 & Test");
    const config = sandboxConfig(root, manual);
    expect(config).toContain("安装 &amp; Test");
    expect(config).toContain("<Networking>Disable</Networking>");
    expect(config).toContain("<ClipboardRedirection>Disable</ClipboardRedirection>");
    const shares = [...config.matchAll(/<MappedFolder>\s*<HostFolder>(.*?)<\/HostFolder>\s*<SandboxFolder>(.*?)<\/SandboxFolder>\s*<ReadOnly>(.*?)<\/ReadOnly>/g)]
      .map(([, host, guest, readOnly]) => [host.replaceAll("&amp;", "&"), guest, readOnly]);
    const expected = [[join(root, "payload"), "C:\\FsTTYInput", "true"]];
    if (!manual) expected.push([join(root, "report"), "C:\\FsTTYReport", "false"]);
    expect(shares).toEqual(expected);
    expect(config.includes(" -Manual")).toBe(manual);
  });

  it("拒绝正式构建和准备后更改的输入", () => {
    const directory = mkdtempSync(join(tmpdir(), "fstty-input-test-"));
    try {
      const inputs = { version: "2.1.0", profile: "release", architecture: "x64", sha256: { "fstty.exe": sha256("a") } };
      const manifest = join(directory, "inputs.json");
      writeFileSync(manifest, JSON.stringify(inputs));
      expect(() => stageSandbox(directory)).toThrow("Debug");
      writeFileSync(manifest, JSON.stringify({ ...inputs, profile: "debug" }));
      writeFileSync(join(directory, "fstty.exe"), "b");
      expect(() => stageSandbox(directory)).toThrow("校验失败");
    } finally {
      rmSync(directory, { recursive: true, force: true });
    }
  });

  it.runIf(process.platform === "win32")("从仓库直接执行来宾脚本时拒绝运行", () => {
    const result = spawnSync("powershell.exe", [
      "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File", join(import.meta.dirname, "test-native-sandbox.ps1"),
    ], { windowsHide: true, timeout: 10000, encoding: "utf8" });
    expect(result.status).toBe(1);
    expect(result.stderr).toContain("Only run this verifier");
  }, 15000);
});
