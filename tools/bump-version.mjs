#!/usr/bin/env node
// 一键版本号提升。用法：
//   node tools/bump-version.mjs 1.1.2        （命令行）
//   bump-version.bat                          （双击后输入）
//
// 覆盖 12 处版本位置（含中英文 README 当前版本声明）：
//   package.json / frontend/package.json / src-tauri/tauri.conf.json（首个 version 字段）
//   src-tauri/Cargo.toml / src-tauri/mcp-launcher/Cargo.toml（首个 version 行）
//   frontend/src/App.tsx（侧栏页脚 v{版本}）
//   README.md / README_ZH.md（当前版本声明行；顶部徽章使用动态 GitHub Release 徽章自动更新）
//   package-lock.json / frontend/package-lock.json（根包两个 version 字段，JSON 感知）
//   src-tauri/Cargo.lock / src-tauri/mcp-launcher/Cargo.lock（成员自身条目）
// vault/ 走独立的 0.x 版本线，第三方依赖恰好等于旧版本号的条目，都不动。
//
// 安全策略：先在内存里对全部文件做校验与替换，任何一处对不上就整体不写，
// 不会留下半改状态。
import { readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
// Windows 检出可能带 CRLF；先归一化，再做 JSON/TOML 解析和版本替换。
const read = (relative) => {
  const text = readFileSync(join(root, relative), "utf8");
  const withoutBom = text.charCodeAt(0) === 0xfeff ? text.slice(1) : text;
  return withoutBom.replace(/\r\n?/g, "\n");
};

function fail(message) {
  console.error(`[错误] ${message}`);
  process.exit(1);
}

const next = process.argv[2];
if (!next || !/^\d+\.\d+\.\d+$/.test(next)) {
  fail(`版本号格式应为 X.Y.Z（如 1.1.2），收到：${next ?? "(空)"}`);
}

// 当前版本以 tauri.conf.json 为参考展示；实际替换按各文件自身结构定位，
// 即使某次手动修改漏掉了单个文件导致版本局部漂移，也能一键收敛到 next。
const current = read("src-tauri/tauri.conf.json").match(
  /"version": "(\d+\.\d+\.\d+)"/,
)?.[1];
if (!current) fail("无法从 src-tauri/tauri.conf.json 读出当前版本号");

/** 按正则替换首个匹配；找不到就抛错，保证绝不静默跳过。 */
function replaceFirst(file, text, pattern, replacement) {
  if (!pattern.test(text)) {
    throw new Error(`${file} 里没有找到匹配 ${pattern} 的版本字段`);
  }
  return text.replace(pattern, replacement);
}

// manifest 的 version 字段都在文件头部，只动第一处，不误伤依赖声明。
const manifestEdits = [
  "package.json",
  "frontend/package.json",
  "src-tauri/tauri.conf.json",
].map((file) => ({
  file,
  apply: (text) =>
    replaceFirst(
      file,
      text,
      /"version": "\d+\.\d+\.\d+"/,
      `"version": "${next}"`,
    ),
}));

// Cargo.toml 的 [package] 在文件最前，同样只动第一处 version 行。
const cargoManifests = [
  "src-tauri/Cargo.toml",
  "src-tauri/mcp-launcher/Cargo.toml",
].map((file) => ({
  file,
  apply: (text) =>
    replaceFirst(
      file,
      text,
      /^version = "\d+\.\d+\.\d+"/m,
      `version = "${next}"`,
    ),
}));

// 侧栏页脚的 v{版本} 展示。
const footerEdit = {
  file: "frontend/src/App.tsx",
  apply: (text) =>
    replaceFirst(
      "frontend/src/App.tsx",
      text,
      /(<div className="app-sidebar-footer-meta"><span>v)\d+\.\d+\.\d+(<\/span>)/,
      `$1${next}$2`,
    ),
};

// README 当前版本行（顶部徽章为 Shields.io 动态 GitHub Release 徽章，无需改写）。
const readmeEdits = [
  {
    file: "README.md",
    apply: (text) =>
      replaceFirst(
        "README.md",
        text,
        /(> \*\*Current version `v)\d+\.\d+\.\d+(`\*\*)/,
        `$1${next}$2`,
      ),
  },
  {
    file: "README_ZH.md",
    apply: (text) =>
      replaceFirst(
        "README_ZH.md",
        text,
        /(> \*\*当前版本 `v)\d+\.\d+\.\d+(`\*\*)/,
        `$1${next}$2`,
      ),
  },
];

// package-lock：JSON 解析后只改根包两个字段，再按 npm 的格式（2 空格缩进）回写。
function editPackageLock(file, text) {
  const data = JSON.parse(text);
  if (
    typeof data.version !== "string" ||
    typeof data.packages?.[""]?.version !== "string"
  ) {
    throw new Error(`${file} 缺少根包 version 字段`);
  }
  if (data.version === next && data.packages[""].version === next) {
    return text;
  }
  data.version = next;
  data.packages[""].version = next;
  return `${JSON.stringify(data, null, 2)}\n`;
}

// Cargo.lock：按从 Cargo.toml 读到的包名，只改成员自身条目。
// lock 里可能没有成员条目（如某些构建配置），没有就跳过并提示。
function editCargoLock(file, text, packageName) {
  const escaped = packageName.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const pattern = new RegExp(`(name = "${escaped}"\\nversion = ")\\d+\\.\\d+\\.\\d+(")`);
  if (!pattern.test(text)) {
    console.log(`  跳过 ${file}（没有 ${packageName} 的成员条目）`);
    return text;
  }
  return text.replace(pattern, `$1${next}$2`);
}

const plans = [
  ...manifestEdits,
  ...cargoManifests,
  footerEdit,
  ...readmeEdits,
  {
    file: "package-lock.json",
    apply: (text) => editPackageLock("package-lock.json", text),
  },
  {
    file: "frontend/package-lock.json",
    apply: (text) => editPackageLock("frontend/package-lock.json", text),
  },
];

// 第一阶段：全部在内存里改完（任何一处抛错都不会进入写入）。
const outputs = [];
for (const plan of plans) {
  const before = read(plan.file);
  const after = plan.apply(before);
  if (after !== before) {
    outputs.push({ file: plan.file, text: after });
  }
}
for (const [lockFile, manifest] of [
  ["src-tauri/Cargo.lock", "src-tauri/Cargo.toml"],
  ["src-tauri/mcp-launcher/Cargo.lock", "src-tauri/mcp-launcher/Cargo.toml"],
]) {
  const name = read(manifest).match(/^name = "(.+)"$/m)?.[1];
  if (!name) fail(`无法从 ${manifest} 读出包名`);
  const before = read(lockFile);
  const after = editCargoLock(lockFile, before, name);
  if (after !== before) {
    outputs.push({ file: lockFile, text: after });
  }
}

if (outputs.length === 0) {
  console.log(`全部版本文件已是 ${next}，无需修改。`);
  process.exit(0);
}

// 写盘前校验全部输出，格式错误也不能留下部分文件已升级的状态。
for (const { file, text } of outputs) {
  if (text.includes("\r")) fail(`${file} 将被写入非 LF 换行，已中止`);
  if (text.charCodeAt(0) === 0xfeff) fail(`${file} 将被写入 BOM，已中止`);
}

// 第二阶段：统一写回（UTF-8 无 BOM、LF）。
for (const { file, text } of outputs) {
  writeFileSync(join(root, file), text, "utf8");
  console.log(`  已更新 ${file}`);
}
console.log(`版本号：${current} → ${next}（更新了 ${outputs.length} 个文件）`);
