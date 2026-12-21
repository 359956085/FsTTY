import { describe, expect, it } from "vitest";
import { prepareNativeInstaller, renderNativeInstaller, validateImage } from "./native-installer.mjs";

function image() {
  const bytes = Buffer.alloc(512);
  bytes.writeUInt16LE(0x5a4d, 0);
  bytes.writeUInt32LE(128, 60);
  bytes.writeUInt32LE(0x4550, 128);
  bytes.writeUInt16LE(0x8664, 132);
  bytes.writeUInt16LE(0x22, 150);
  bytes.writeUInt16LE(0x20b, 152);
  return bytes;
}

const desktop = {
  ProductName: "FsTTY",
  OriginalFilename: "fstty.exe",
  ProductVersion: "2.1.0-beta.3",
  NumericVersion: "2.1.0.0",
};

describe("原生安装输入", () => {
  it("校验两种程序的身份和完整 Beta 版本", () => {
    const broker = { ...desktop, ProductName: "FsTTY Broker", OriginalFilename: "fstty-broker.exe" };
    for (const info of [desktop, broker]) {
      expect(() => validateImage(image(), info, info.OriginalFilename, info.ProductVersion)).not.toThrow();
      expect(() => validateImage(image(), info, info.OriginalFilename, "2.1.0")).toThrow("版本");
      expect(() => validateImage(image(), info, info.OriginalFilename, "2.1.0-beta.4")).toThrow("版本");
    }
    expect(() => validateImage(image(), broker, "fstty.exe", desktop.ProductVersion)).toThrow("产品");
  });

  it.each([
    ["ProductName", "FsTTY Broker"], ["OriginalFilename", "unrelated.exe"], ["NumericVersion", "2.0.0.0"],
  ])("拒绝错配的 %s", (key, value) => {
    expect(() => validateImage(image(), { ...desktop, [key]: value }, "fstty.exe", desktop.ProductVersion))
      .toThrow("产品或版本");
  });

  it.each([
    ["DOS", 0, 0], ["PE", 128, 0], ["ARM64", 132, 0xaa64], ["DLL", 150, 0x2022], ["PE32", 152, 0x10b],
  ])("拒绝 %s 不匹配", (_reason, offset, value) => {
    const data = image();
    data.writeUInt16LE(value, offset);
    expect(() => validateImage(data, desktop, "fstty.exe", desktop.ProductVersion)).toThrow("x64");
  });

  it("拒绝截断或越界的 PE 头", () => {
    const oversized = image();
    oversized.writeUInt32LE(0xffffffff, 60);
    for (const bytes of [image().subarray(0, 60), oversized]) {
      expect(() => validateImage(bytes, desktop, "fstty.exe", desktop.ProductVersion)).toThrow("x64");
    }
  });

  it("拒绝路径形式的构建类型和不可表示的 Windows 版本", () => {
    expect(() => prepareNativeInstaller("../debug")).toThrow("debug");
    for (const invalid of ["2.1.0-beta.0", "2.1.0\n!error", "2.1.65536"]) {
      expect(() => renderNativeInstaller(invalid)).toThrow();
    }
  });
});

