<div align="center">

<img src="./Logo/Banner.png" alt="HiveDock — 所有 AI 编程 Agent 的共享大脑与装备扩展坞" width="100%" />

# HiveDock

**终结多 Agent 失忆与重复配置：用一个本地桌面应用，让 Claude Code、Codex、DeepSeek、Kimi、Copilot 等 10+ 客户端共享同一份记忆、Skills 与 MCP。**

[![版本](https://img.shields.io/github/v/release/Zafer-Liu/hivedock?label=%E7%89%88%E6%9C%AC&color=blue)](./CHANGELOG.md)
[![官网主页](https://img.shields.io/badge/官网主页-HiveDock-F5A623?style=flat-square)](https://easysi.si)
[![帮助文档](https://img.shields.io/badge/帮助文档-15%20篇指南-D97706?style=flat-square)](https://easysi.si/docs)
[![Discord 交流群](https://img.shields.io/badge/Discord-交流群-5865F2?style=flat-square&logo=discord&logoColor=white)](https://discord.gg/37qjgNskwm)
[![License](https://img.shields.io/badge/License-Apache%202.0-yellow.svg)](LICENSE)
[![Stars](https://img.shields.io/github/stars/Zafer-Liu/hivedock?style=flat-square)](https://github.com/Zafer-Liu/hivedock/stargazers)
[![CI](https://img.shields.io/github/actions/workflow/status/Zafer-Liu/hivedock/ci.yml?style=flat-square&label=CI)](https://github.com/Zafer-Liu/hivedock/actions)
[![Platform](https://img.shields.io/badge/平台-Windows%20%7C%20macOS%20%7C%20Linux-blue?style=flat-square)](#安装)
[![Tauri](https://img.shields.io/badge/Tauri-2-24C8DB?style=flat-square&logo=tauri)](https://tauri.app)
[![React](https://img.shields.io/badge/React-19-61DAFB?style=flat-square&logo=react)](https://react.dev)
[![Rust](https://img.shields.io/badge/Rust-stable-CE422B?style=flat-square&logo=rust)](https://www.rust-lang.org)
[![赞助商 88API](https://img.shields.io/badge/赞助商-88API-FF6B35?style=flat-square&logo=OpenAI&logoColor=white)](https://88api.net/sign-up?aff=VNNV)

<a href="https://trendshift.io/repositories/49930?utm_source=trendshift-badge&amp;utm_medium=badge&amp;utm_campaign=badge-trendshift-49930" target="_blank" rel="noopener noreferrer"><img src="https://trendshift.io/api/badge/trendshift/repositories/49930/daily?language=Rust" alt="Zafer-Liu%2Fhivedock | Trendshift" width="250" height="55"/></a>

[🌐 官网主页](https://easysi.si) · [📖 帮助文档](https://easysi.si/docs) · [💬 Discord 交流群](https://discord.gg/37qjgNskwm) · [📝 更新日志](./CHANGELOG.md) · [💌 特别活动](#特别活动) · [🎬 演示视频](#演示视频) · [✨ 项目亮点](#亮点) · [🧬 记忆中心](#记忆中心) · [📚 Skill 库](#skills) · [🔌 MCP 中心](#mcp-服务器中心) · [⚙️ 快速安装](#安装) · [🚀 快速上手](#快速上手) · [❓ FAQ](#faq)

[English](./README.md) | **简体中文**

</div>

---

<a id="特别活动"></a>

## 💌 特别活动：2026 年度来信

> **v2.3.0 特别上新** —— 这一年你与 AI 助理并肩写下了多少代码、走过了多少深夜？更新至 **v2.3.0**，打开 HiveDock「**记忆中心 → 年度来信**」，一键回顾属于你的 2026，生成可保存分享的专属长图来信。

<p align="center">
  <a href="https://www.bilibili.com/video/BV1SvSszFEUA/">
    <img src="./Images/annual-letter-2026-cover.jpg" alt="HiveDock 特别活动：2026 年度来信（点击前往 Bilibili 观看中文版）" width="100%" />
  </a>
</p>

<p align="center">
  <a href="https://www.bilibili.com/video/BV1SvSszFEUA/"><img src="https://img.shields.io/badge/Bilibili-观看中文高清版-00A1D6?style=for-the-badge&logo=bilibili&logoColor=white" alt="在 Bilibili 观看中文高清版" /></a>
  &nbsp;
  <a href="https://youtu.be/SCza0GuPKL0"><img src="https://img.shields.io/badge/YouTube-Watch%20English%20Version-FF0000?style=for-the-badge&logo=youtube&logoColor=white" alt="Watch English Version on YouTube" /></a>
</p>

---

<a id="演示视频"></a>

## 🎬 演示视频

https://github.com/user-attachments/assets/36484416-8366-49db-ab9a-96eec78c5020

---

<a id="亮点"></a>

## ✨ 项目亮点

**HiveDock** 是基于 **Tauri 2 + React 19 + Rust** 构建的本地优先桌面扩展坞，专为同时使用多个 AI 编程 Agent 的开发者打造：

- **🧬 共享记忆（L0 → L3）、自动梦境巩固与实时蜂巢拓扑**：跨 11+ 客户端采集与检索会话记忆，沉淀可检索事实、近 30 天工作记忆与人工把关的长期 Profile，支持默认关闭的后台 **Memory Dreaming** 自动记忆巩固（每日预算、失败退避重试与全自动/审阅模式），内置由真实采集/注入事件驱动的「蜜蜂采集分发蜂巢拓扑」与「记忆蜂巢」领域视图，并通过 Hook 与内置 `hivedock-memory` MCP 注入到所有已接入 Agent。
- **📚 共享 Skill 装备库与蜂巢广场（Hive Plaza）**：集中扫描、对比、发布与装备 `SKILL.md` 技能，支持内容哈希漂移检测、一键回滚、精选技能市场，以及用于发现、获取、发布社区与官方 Skill 卡片的 **Hive Plaza**（按主题安装并仅同步到指定客户端）。
- **🔌 统一 MCP 中枢**：一处维护服务配置，一键分发至 10+ 客户端原生格式，支持工具发现与本机调用观测（Prompt 与工具内容绝不离机）。
- **🧰 开发者工具箱**：真实 Token 用量统计、端口占用清理、实时网络与代理测速、可视化环境变量编辑、配置备份与 AES-256-GCM 端到端加密云同步（支持自部署 **云端 Remote MCP**，见 [部署指南](./vault/DEPLOY_GUIDE.md)）；支持中英文、HiveDock 招牌主题（`hive-light` / `hive-dark`）与 Fluent 明暗界面。
- **📖 独立官网与帮助文档中心**：交互式原理演示与原应用内全部 15 篇中英双语帮助说明已整合上线至 **[easysi.si](https://easysi.si)**（[帮助文档直达](https://easysi.si/docs)）。

---

## 🎬 核心原理

三大系统，一个目标：让每个 Agent 拥有同一份记忆、技能与工具——不重复配置、不丢失上下文。

| 系统 | 解决的痛点 | 看原理 |
|------|-----------|--------|
| **🧬 记忆** | 全量注入撑爆上下文；不注入丢失连续性 | [蜂巢拓扑](#蜂巢拓扑) · [L0→L3 流转](#记忆原理深入) |
| **📚 Skill** | 在 Agent 之间复制 SKILL.md；看不见版本漂移 | [共享库](#skill原理深入) |
| **🔌 MCP** | 每个 Agent 要自己的配置格式；跨 10 个客户端排查调用如噩梦 | [统一管理](#mcp原理深入) |

---

<a id="sponsors"></a>

## 💖 赞助商

感谢 **[88API](https://88api.net/sign-up?aff=VNNV)** 赞助本项目！88API 是一家由香港企业运营、主要面向开发者、创作者与 AI 应用用户的一站式多模型 API 平台，通过统一接口接入文本、图片、语音和视频模型，覆盖 AI 编程、智能翻译、内容创作、配音、图像生成、视频生成等常见工作流。可直接在 HiveDock 中完成 Provider 添加并切换，支持国际主流付款方式，可提供发票，提供企业级稳定服务。**[通过此链接注册](https://88api.net/sign-up?aff=VNNV)** 即可获得专属赠送额度！

<p align="center">
  <a href="https://88api.net/sign-up?aff=VNNV"><img src="frontend/public/88api-banner.jpg" alt="88API — 文本、图片、语音、视频一体化 API" width="600"></a>
</p>

---

## 📑 完整目录

- [💌 特别活动：2026 年度来信](#特别活动)
- [核心原理](#核心原理)
- [记忆中心](#记忆中心)
  - [实时蜂巢采集与分发拓扑](#蜂巢拓扑)
  - [记忆原理深入：L0–L3](#记忆原理深入)
  - [云保险库与云端 Remote MCP](#云端-mcp)（[部署指南](./vault/DEPLOY_GUIDE.md)）
- [Skill 管理](#skills)
  - [Skill 原理深入：扫描 → 发布 → 装备](#skill原理深入)
- [MCP 连接中心](#mcp-服务器中心)
  - [MCP 原理深入：一份配置，十个客户端](#mcp原理深入)
- [用量统计与系统工具箱](#系统工具箱)
- [安装方式](#安装)
- [快速上手](#快速上手)
- [模型配置](#llm-配置)
- [数据存储](#数据路径)
- [遥测与 Hook 接入](#遥测接入)
- [版本更新](#版本更新)（[CHANGELOG.md](./CHANGELOG.md)）
- [FAQ](#faq)
- [参与贡献](#参与贡献)
- [License](#license)

---

<a id="记忆中心"></a>

## 🧬 记忆中心 —— 所有 Agent 共享一个大脑

让每个编码 Agent 记住你的偏好、决策与当前进展，并让其他所有 Agent 从中受益。

<a id="蜂巢拓扑"></a>

### 🐝 实时蜂巢采集与分发拓扑

![HiveDock 实时蜂巢采集与分发拓扑](Images/animations/hive-swarm.gif)

记忆中心内置可折叠的「**客户端采集与记忆分发**」实时蜂巢拓扑，直接由各客户端的真实配置与实时事件驱动：

- **事件驱动工蜂飞行**：当客户端存在实时运行会话或新采集事件到达时，琥珀金工蜂由客户端飞入中央 HiveDock 蜂巢；当发生真实 Hook 注入或 `hivedock-memory` MCP 召回时，翠绿工蜂从蜂巢飞向对应客户端。无实时事件时保持安静待命、零后台空转。
- **客户端状态直查**：点击任意客户端节点即可查看其采集通道（Hook / 本地扫描 / 桥接插件）与分发通道（Hook 注入 / 记忆 MCP）详情，再次点击取消选中；亦支持点击「试飞」单次预览动效。
- **精简操作条**：提取模型就绪状态、一键整理对话记忆（支持运行中中断）与文件夹导入收敛在底部单行工具栏。

<a id="记忆原理深入"></a>

### 🎬 记忆如何流转：L0 → L3

![How memory flows: L0 to L3](Images/animations/memory-system.gif)

每次 agent 完成的会话成为原始事件（L0）；LLM 从每次会话提取 1–3 条带类型的记录（L1）；每 30 天的 L1 证据整编为工作记忆（L2）；L2 的草稿经人工确认后发布为长期 Profile（L3），在每个会话开局注入到所有连接的 agent。分层让上下文预算保持小巧，同时保留回到原始会话的审计链。

**为什么重要**：不用「粘贴 50 万 token 历史」的代价获得持久记忆；人工发布门防止模型错误污染长期偏好。

### 🧬 四层记忆模型（L0–L3）

| 层级 | 名称 | 来源 | 作用 |
|------|------|------|------|
| L0 | 事件账本 | Hook 事件 / 本地转录扫描原文 | 审计源，整体从不注入 |
| L1 | 可检索记忆 | 每次会话结束自动提取 1–3 条事实 / 决策 / 约束 / 偏好 | 语义 + 关键词按需召回 |
| L2 | 近 30 天工作记忆 | 近期 L1 证据 map-reduce 压缩 | 会话启动时注入 |
| L3 | 长期 Profile | 基于 L2 起草，人工发布闸门 | 每轮提问注入稳定偏好与约束 |

### 📥 自动沉淀（Agent → 记忆）

- 支持 **Codex、Claude Code、Qoder、WorkBuddy、MiniMax Code、Kimi、GitHub Copilot、ZCode、DeepSeek Harness、Gemini CLI、Antigravity** 十一个来源——除 DeepSeek Harness 外均可一键安装 Hook 采集与注入（Kimi 通过托管插件、GitHub Copilot 通过个人 Hook 文件交付），DeepSeek Harness 支持桥接插件等价注入与 zstd 压缩会话解析；全部支持本地转录扫描（ZCode 直接读取其 SQLite 会话库）
- 会话先落盘本地 SQLite 账本再异步提取——离线、模型未配置都不丢采集记录，排队中的提取可取消，失败会话可手动重跑
- 「待提取记忆」「已整理对话」面板随时回看完整对话、提取进度与失败原因（失败原因附带模型原始输出，便于诊断）
- **手动清洗**根据本地 BGE 语义候选和模型建议整理 L1，与默认关闭的**自动记忆巩固（Dreaming）**各自保留任务和审阅记录。
- 手动清洗和 Dreaming 遇到模型连接中断、超时、限流或临时服务错误时，依次等待 **1、5、15、30 分钟**，最多自动重试 4 次。每次从上次失败开始计时，服务商要求等待更久时以其为准。等待期间可暂停，重试耗尽后再提示失败。重试只针对未完成的审阅，不重复执行记忆写入。密钥、配置、预算及权限问题需按提示处理。
- Dreaming 每页筛查最多 256 条 L1。有可独立审阅的候选时，后台准备下一页，同时逐组审阅，建议随处理结果出现。最多预取一页、同时只发一个审阅请求。CPU 繁忙或可用内存不足时改成交替处理，积压增多时优先消化已入队的组。
- 模型限流、暂时不可用或预算不足时，本地筛查仍可继续。跨页时间线等扫描结束后再审阅，提前生成的自动修改等候冲突核对，并在写入前复查来源和权限。缺少语义向量时保留复查机会，运行期间新增或变化的记忆留到下一轮。
- 同一个本机数据库只允许一个实例执行梦境任务。每页筛查、每组审阅完成后自动保存进度，无需手动续段。单轮整理没有固定时长或调用次数上限。自动整理按设置在闲时启动，前台繁忙时让步。手动暂停后，即使重启也需点击「继续整理」。每次模型请求（含重试）都会复查运行策略。策略无法读取时不会自动写入。
- 审阅结果只统计本次操作实际改变的项目；切换冲突依据会保留已编辑的正文。梦境明细从现存 L0 读取原文摘录，不再将摘录永久写入简报。
- 从记忆中心的简报或侧栏打开「梦境管理」。**深度自动**不产生人工待审项，AI 自动处理建议和来源冲突。未满足修改条件的记录保持原样，在「已处理」中查看结果。切换模式不会自动采用已结束轮次的旧建议。
- 「仅生成建议」和「安全自动」保留人工审阅。可按类型筛选并跨页勾选最多 200 项建议，批量采用或跳过；来源冲突逐项裁决。在「已处理」可单项撤销人工决定。
- 「待重试」按组列出未完成的记忆和失败原因。「重试此组」只处理所选组；「继续整理」会恢复整轮任务。
- 「梦境管理 → 设置 → 每日预算」默认不限制每日调用次数、Token 或预估费用。可分别设置上限并点击「保存预算」，填 0 取消对应限制。已保存的限额保留。即使不限额，仍按本机自然日统计用量；立即整理和重试计入，手动清洗不计入。清空简报或重启不会重置用量。
- 发出请求前按输入字节和最大输出预留，收到用量后结算；没有回执时保留估算。费用按模型目录或手填的每百万 Token 美元单价估算，不代表实际账单。开启费用上限但价格未知时会暂停。额度不足时保留进度，调高限额或本地跨日后可继续；自动续跑仍须满足闲时条件。
- 自动修改和人工采用的建议分开撤销。深度自动模式会直接删除过期 L1，并清理不再被引用的 L0 原文；这些直接删除的内容无法回退。
- **本地规则**优先处理同源、同会话、同一事件且正文、主题、类型、保留期限与事件时间一致的重复项，也能识别特定摘要保留期限错误与过期的固定结束语。规则须覆盖整簇，否则交给模型。自动操作仍受保护状态、内容版本与待决冲突约束。
- **来源冲突**：深度自动会对主题、类型及保留期限一致且有唯一最新来源的冲突单独调用模型核对，计入每日用量。仅当 AI 确认替代并引用该来源原文时才采用最新原文，时间较新本身不构成替代依据。无法确认时保留各版本。替代关系留在本机，支持「撤销自动修改」，不会因此删除对话原文。多会话或多智能体支持的记忆不按冷会话自动清理。
- 「跳过」只对本次建议生效。「不再建议」会在来源不变时停止同类建议和自动操作，不影响手动清洗。清空历史会保留这项偏好，本轮结束后可在「设置」中重置。
- 筛查时，概览显示本批已比对的相关记忆数和距上次进展的时间。比对数不计入「已扫描」。连续 45 秒没有新进展时，筛查星轨停下并显示等待时长，不会暂停整理。绕月星点和标题旁的动态圆点表示审阅或结果核对仍在进行，不代表完成比例。开启系统「减少动态效果」后仍可查看文字和进度。
- **整理效果**：先显示所选轮次的扫描与审阅进度，再补充本地初筛、合并、采用、回退及模型成本。全库待检数量独立统计，切换轮次不必等待重新计数。L0 字节仅指清理的原文，不代表磁盘释放量。检索表现使用本机 14 天保留期内、轮次前后等长的已保存记录，不重放查询；非空率不等于准确率。缺少价格或未采集的旧指标显示「—」。
- **从文件夹导入**：指定任意转录文件夹，直接提取其中的记忆

### 🔎 搜索、重要度与分页浏览

- **语义搜索与分页浏览**：记忆中心内直接对 L1 记忆做语义 + 关键词混合检索，支持 SQLite v10 分页浏览与「记忆蜂巢」领域拓扑探索
- **重要度评分**：每条记忆有分数与证据（支撑会话数 / 来源 Agent 数 / 召回次数），可置顶钉住
- 任意记忆可就地编辑 / 删除，也可手动新增条目
- 支持一键重置 L1 重新提取（需要干净重建时）

### ⏱️ L2/L3 定时重算

已发布的 L2 工作记忆与 L3 画像不再依赖手动点按钮：

- 应用常驻时每半小时检查一次：有新记忆且到达设置间隔（L2 默认 **7 天**）才重建
- L2 更新过且到达间隔（L3 默认 **30 天**）时重建草案并**自动发布**
- 间隔与开关在 **设置 → 记忆定时重算**，改动即时生效
- 每次后台运行都记录在记忆注入页；手动整理不受影响，随时可用

### 💉 记忆注入（记忆 → Agent，双通道）

| 通道 | 机制 | 适用场景 |
|------|------|----------|
| Hook 自动发送 | 会话开始时发送长期偏好和工作记忆；后续提问时，已确认发送过且没有变化的偏好不会重复发送 | 开局获得工作背景，全程遵循长期偏好 |
| 共享记忆 MCP（`hivedock-memory`） | Agent 按需调用 `recall_memory` 语义检索 | 只取任务相关记忆，控制上下文体积 |

**一键接入：** 为 **Claude Code、Claude Desktop、Codex CLI、Codex Desktop、Qoder、WorkBuddy、MiniMax Code、Kimi、ZCode、DeepSeek Harness、Gemini CLI、Antigravity** 一键安装 / 卸载共享记忆 MCP，并为所有支持 Hook 的 Agent 管理采集与注入 Hook；数据目录支持按设备自定义。客户端通过稳定启动器连接；数据库结构升级后，HiveDock 会结束无法证明支持新结构的记忆服务会话，让客户端重连到已发布的运行副本；结构版本相同的会话保持运行。完整的 Hook、密钥隔离与观测规则详见 [在线帮助文档](https://easysi.si/docs)。

### 🔗 DeepSeek Harness 桥接插件

[dsh-vibe-assistant-bridge](https://github.com/Zafer-Liu/dsh-vibe-assistant-bridge) 是官方桥接插件，让 DeepSeek Harness 成为 HiveDock 的一等公民——一个 bundle，六项能力：

| 能力 | 作用 |
|------|------|
| **记忆注入** | 每次会话开局注入 L2/L3 共享记忆（离线快照回退） |
| **MCP 调用观测** | 工具调用边界上报本地账本（不记录参数与返回内容） |
| **Token 用量上报** | 逐条消息实时上报，与转录扫描口径幂等去重 |
| **会话结束收集触发** | 会话停止即触发 L0→L1 提取（无需等待扫描周期） |
| **召回工具** | `recall_memory` / `get_user_profile` 注册为 dsh 原生工具 |
| **Skill 工具** | `list_shared_skills` / `read_shared_skill` 注册为 dsh 原生工具 |

**安装：** 在 HiveDock 的 MCP 库点「一键接入」，或在 dsh 桌面版的 **Plugins → Add plugin** 粘贴 `dsh-vibe-assistant-bridge`。需 HiveDock 在本地运行（回环 HTTP 端口 9420）。HiveDock 也能识别 `dsh-hivedock-bridge`；新包的兼容版本固定前，一键接入仍默认使用旧包。

**源码与开发：** [Zafer-Liu/dsh-vibe-assistant-bridge](https://github.com/Zafer-Liu/dsh-vibe-assistant-bridge)（MIT）。也可通过 `dsh-plugin` topic 在社区插件目录发现。

### ✍️ 自定义记忆

在「近 30 天工作记忆」或「长期 Profile」卡片下手写补充记忆：只有用户能删改，自动清洗不会碰它们，且始终注入。

<a id="云端-mcp"></a>

### ☁️ 云保险库与云端 Remote MCP（可选）

多台设备共享同一份大脑，并让手机端与远程 AI 客户端（Google Gemini、Cherry Studio、RikkaHub、OpenWebUI、iOS 快捷指令等）在桌面端关机时也能直接读写记忆：

- **云端 Remote MCP（Streamable HTTP `/mcp`）与 REST 接口**：提供 `get_session_context`、`get_user_profile`、`list_memory_domains`、`recall_memory`、`save_memory`、`forget_memory` 工具，以及 `/memory/context`、`/memory/profile`、`/memory/domains`、`/memory/recall`、`/memory/save`、`/memory/forget`。支持单用户 **OAuth 2.1**（RFC 9728 / RFC 8414 / 动态注册 / PKCE `S256` 与静态机密 Client ID/Secret）及 **Bearer PAT** 认证（OAuth Token 仅限访问 `/mcp` 与 `/memory/*`，隔离 `/objects*`、`/tombstones` 与 `/vault/upstream/sync`）。
- **双模式兼容（方案一直连 + 方案二网盘桥接）**：
  - **方案一（`server` 直连）**：桌面端直接与 `agent-manager-vault`（`/objects` CAS）同步，延迟最低。
  - **方案二（`baidu` / `webdav` / `s3` + 上游信封桥接）**：桌面端继续向百度网盘 / WebDAV / S3 同步加密信封 `vault.amv`（`AMVAULT1`），香橙派或云端 `vault` 通过 `VAULT_UPSTREAM_KIND=webdav|file` 双向合并该信封（ETag 跳过、`If-Match` 防覆盖、写入 1s 防抖回写）；桌面端支持可选关联该外部云端 MCP（推送后主动通知立即拉取并在记忆中心展示状态）。
- **混合语义检索、双维度正交过滤与优先级排序**：可选 OpenAI 兼容 Embedding，内置 **SQLite 持久化向量缓存**、后台协同预热与单次查询预算（`VAULT_EMBEDDING_QUERY_BUDGET`）；`recall_memory` 支持 `domains` × `memory_types`、`date_from`/`date_to` 按日期过滤，省略或留空 `query` 可按时间倒序浏览（`recent_browse` / `date_only_browse`）；`save_memory` 写入的 `constraint`/`preference` 默认进 `l3` 并自动置顶。
- **桌面端实时状态指示与三步诊断**：顶栏内置云保险库与云端 MCP 状态胶囊，支持连通性 / 凭据 / MCP 握手诊断及移动端地址一键复制（方案一每 60s 可见窗口轻量探活；方案二按需探测以免触发网盘限流）。
- 同步范围：L2 / L3 已发布文档（含来源证据）+ 用户自定义记忆 + 用量统计。WebDAV、S3 和百度网盘还将全部自动提取的 L1 记忆按**设备维度只读镜像**共享，包含“仅本会话”、短期与长期记忆并保留原标签。每台设备只写自己的聚合，对端的删除与重整理随之传播，镜像不重复上传。
- 领域分类随记忆同步；WebDAV / S3 另同步独立标签目录，显式用户状态（置顶/召回）与镜像重新分类跨设备合并；跨设备恢复（ZIP 导入）自动轮换设备身份。可选同步模型配置（默认关闭），传输中由同步密码加密。
- **AES-256-GCM 端到端加密**：密钥派生自同步密码、不落盘；默认零知识盲存，配置 `VAULT_SYNC_PASSWORD` 后开启服务端托管解密以支持手机端免传 `X-Vault-Key`。
- **百度网盘**：在「设置 → 云端记忆库 → 百度网盘」获取授权并粘贴刷新令牌，点「一键部署」选择个人工具目录（多设备请各自申请独立 `refresh_token`，避免 OpenList 轮换互顶）。已有部署继续使用 `/VibeAssistant/agent-manager/vault.amv`；未绑定设备可识别唯一存在的 `/HiveDock/vault.amv`，同时存在两份时会暂停同步。
- **完整文档索引**：
  - **[📖 云端 MCP 详细部署指南（`vault/DEPLOY_GUIDE.md`）](./vault/DEPLOY_GUIDE.md)** — 涵盖 Linux VPS（Docker + Caddy / Nginx / `systemd`）、Railway、Render、Fly.io、Cloud Run、香橙派/树莓派（共用反代、单卡 NPU 向量调优、避开 `tmpfs` `/var/log` 持久化日志与轮转）、Tailscale / Cloudflare Tunnel、双模式一键切换与排错表。
  - **[服务端接口与环境变量说明（`vault/README.md`）](./vault/README.md)** — API 契约、环境变量与单元测试。

---

<a id="skills"></a>

## 📚 Skill 管理 —— 共享技能库与技能市场

<a id="skill原理深入"></a>

### 🎬 Skill 如何流转：扫描 → 发布 → 装备

![How skills flow: scan, publish, equip](Images/animations/skill-system.gif)

每个 agent 的 `SKILL.md` 文件扫描进共享库，按内容哈希识别。任何同步前预览确切的新增（绿）、更新（黄）、冲突（红）。「发布 + 装备」一步把批准的技能写回每个 agent 的目录。版本漂移按 agent 可见；一键回滚最近一次发布，或把本地修改采纳为共享新版。技能市场从 OpenAI 与 Anthropic 官方仓库安装精选技能，下载受限且路径校验。

**为什么重要**：不再问「哪个 agent 有这个技能的最新版」；冲突是显式选择而非静默覆盖；市场技能在落盘前经审计。

- **Skill 库**：扫描各 Agent 的 `SKILL.md` 汇入共享库，按内容哈希预览新增 / 更新 / 冲突后确认同步；「发布 + 装备」一步完成，支持批量操作、各 Agent 版本漂移检测、最近一次发布一键回滚，以及「采纳本地」把某个 Agent 的本地修改升为共享新版
- **技能市场**：浏览并安装来自 **OpenAI / Anthropic 官方仓库**的精选技能——下载体量受限、每个相对路径都经过校验、下载的脚本绝不执行
- **蜂巢广场（Hive Plaza）**：登录后可使用「发现」「已获取」「发布」页签浏览社区与官方 Skill 卡片，支持点赞与评论、安装时必选至少一个主题、完整保留随附脚本，并仅向指定客户端同步

---

<a id="mcp-服务器中心"></a>

## 🔌 MCP 服务器中心

本机 MCP 服务器的统一目录——管理一次，处处分发。

<a id="mcp原理深入"></a>

### 🎬 MCP 如何流转：一份配置 → 十个客户端

![How MCP flows: one config to ten clients](Images/animations/mcp-system.gif)

统一目录定义你的 MCP 服务器；HiveDock 写出每个客户端的原生配置格式（Claude JSON、Codex TOML、dsh YAML 等十种）。stdio 中继位于 Agent 与服务器之间，观测调用边界（服务器、工具、成功、耗时——绝不记录参数与返回内容），并上报本地遥测账本。配置变更热重载到运行中的客户端，无需重启。

**为什么重要**：不再手改十个配置文件；在一个地方排查「哪个工具何时失败」；你的 prompt 与工具输出绝不离开本机。

**本地服务器管理：**

- **本地扫描**：自动检测 npm 全局安装的 MCP 包
- **智能解析**：粘贴任意文本（官方文档、安装说明），AI 自动提取配置
- **手动添加**：stdio / SSE 配置

**目录与分发：**

- 常用 MCP 服务器集中保存为目录条目
- 一键安装到 Claude Code、Claude Desktop、Codex CLI、Codex Desktop、Qoder、WorkBuddy、MiniMax Code、Kimi、ZCode 等宿主
- 从各 Agent 现有配置一键导入，安装状态实时可视（已安装 / 配置漂移）

---

<a id="系统工具箱"></a>

## 🧰 用量统计与系统工具箱

### 📊 Token 用量统计

![用量统计：Token 消耗、缓存命中与避免重复发送的比例](Images/animations/usage-system.gif)

聚合各 Agent 本机转录的真实输入 / 输出 / 缓存用量，口径与供应商计费对齐——覆盖 Codex、Claude Code、Qoder、WorkBuddy、MiniMax Code、Kimi、GitHub Copilot、DeepSeek Harness、Gemini CLI、OpenCode、OpenClaw 等：

- 汇总看板 + 逐会话用量明细 + 实时会话动态
- 记忆注入摘要：按客户端统计自动发送次数、避免重复发送的比例和估算 Token 用量。界面展示处理结果，内部校验信息保留在日志中。

<a id="端口管理"></a>

### Port Manager 端口管理

- 查看当前机器上所有正在监听的端口：端口号、协议、PID、进程名
- 一键终止占用指定端口的进程——排查「端口被占用导致启动失败」的最快路径

<a id="网络管理"></a>

### 网络管理

- **实时流量**：按网卡逐口的下载 / 上传速率，带滚动曲线图
- **网卡列表**：IPv4 / IPv6 地址、MAC、MTU
- **公网 IP**：直连与代理出口分别探测（自动识别代理）
- **带宽测速**：延迟 / 下行 / 上行，直连与代理两条链路各测一遍

<a id="环境变量"></a>

### 环境变量

等价于 Windows「编辑系统环境变量」对话框，但不用碰注册表编辑器：

- **用户 / 系统**两级作用域分标签管理（系统级修改需要以管理员身份运行应用）
- **PATH 类变量逐条分行编辑**——新增、删除、调整顺序都在可视化列表里完成，不再跟一串分号搏斗
- 含 `%引用%` 的值按 `REG_EXPAND_SZ` 存储，并附展开后的效果预览
- 修改后广播 `WM_SETTINGCHANGE`，新启动的进程立即拿到新值
- 关键变量（PATH、PATHEXT、WINDIR 等）受删除保护，防止误删断送命令行

---

<a id="安装"></a>

## ⚙️ 安装方式

### 下载预构建安装包（推荐）

从 [Releases](https://github.com/Zafer-Liu/hivedock/releases) 下载：

| 平台 | 包 |
|------|-----|
| Windows x64 | `-x64-setup.exe`（NSIS 安装包） |
| macOS Apple Silicon | `-aarch64.dmg` |
| macOS Intel | `-x64.dmg` |
| Linux x64 | `-amd64.AppImage` / `-amd64.deb` |

### 从源码构建

**前置依赖**：[Node.js](https://nodejs.org) ≥ 18、[Rust](https://rustup.rs) stable、[Tauri 前置依赖](https://tauri.app/start/prerequisites/)（Windows 需要 VS C++ 生成工具）。

```bash
git clone https://github.com/Zafer-Liu/hivedock.git
cd hivedock

# 安装依赖
npm install
cd frontend && npm install && cd ..

# 开发模式运行
npm run dev

# 生产构建
npm run build
```

构建产物在 `src-tauri/target/release/bundle/` 下。

Windows 的 `npm run dev` 会将 Cargo 构建目录设为 Medium 完整性，避免继承沙箱工作区的 Low 标签后，程序无法写入 AppData、报 SQLite 只读错误。此预检仅调整构建产物目录，不修改数据库或工作区的权限。

---

<a id="快速上手"></a>

## 🚀 快速上手

1. 首次启动查看记忆中心、Skill、MCP 的模块介绍；也可从 **设置 → 重新打开使用引导** 重看。默认首页为记忆中心。
2. 在记忆中心手动添加项目背景或偏好；需要自动提取时，在设置保存并验证记忆提取模型，再检查记忆采集与注入。
3. 在技能库阅读本地 Skill，选择目标客户端发布；在已发布页面查看部署状态与差异。
4. 在 MCP 连接中心导入或添加服务，检查命令或 URL，为需要的客户端配置，并查看工具与调用记录。

整个流程无需导入或启动客户端进程。

---

<a id="llm-配置"></a>

## 🤖 LLM 配置说明

记忆自动提取与整理需要配置模型；手动记忆管理、Skill 与 MCP 配置可独立使用。在 **设置 → 记忆提取** 中添加：

| 字段 | 说明 | 示例 |
|------|------|------|
| 名称 | 自定义，随便填 | DeepSeek |
| Base URL | 任意 OpenAI 兼容 API | `https://api.deepseek.com/v1` |
| API Key | 对应的 API Key | `sk-xxx` |
| 模型 | 模型名称 | `deepseek-chat` |

点击 **测试连接**，绿色即配置成功。API Key 落盘前经 AES-256-GCM 加密（机器绑定）。

**内置预设**：**88API**（赞助商入口，Base URL 已预填——填入 Key 即可使用）、DeepSeek（`deepseek-chat`）、OpenAI（`gpt-4o-mini`）或任意自定义兼容端点。任意已填 Key 的提供商均可**一键获取模型列表**，新模型无需手动填写。

**本地模型（Ollama）**：设置页内置 Ollama 模块——连接后自动列出已拉取模型（参数规模 / 量化 / 体积），一键接入为自定义提供商或直接设为记忆提取模型。

---

<a id="数据路径"></a>

## 📁 数据存储路径

| 数据 | Windows | macOS / Linux |
|------|---------|---------------|
| 历史运行配置（保留，不再使用） | `%APPDATA%\hivedock\agents.json` | macOS 使用 `~/Library/Application Support/hivedock/`；Linux 数据目录为 `~/.local/share/hivedock/`、配置目录为 `~/.config/hivedock/` |
| LLM 提供商 | `%APPDATA%\hivedock\llm_config.json` | 数据目录 |
| 记忆与遥测数据库 | `%APPDATA%\hivedock\telemetry.sqlite3` | 配置目录 |
| Agent 数据源目录覆盖 | `%APPDATA%\hivedock\agent_source_paths.json` | 配置目录 |
| 历史 Caddyfile（不再使用） | `%APPDATA%\hivedock\Caddyfile` | — |
| Claude Desktop MCP 配置 | `%APPDATA%\Claude\claude_desktop_config.json` | `~/Library/Application Support/Claude/claude_desktop_config.json` |

上表是新安装的默认路径。升级后仍可读取既有 `agent-manager` 目录；Windows 用户可按[离线迁移与升级验收说明](src-tauri/installer/README.md)切换。「设置」页也可**导出 / 导入配置备份**，用于备份和灾难恢复。

---

<a id="遥测接入"></a>

## 🔌 遥测与外部接入（实验性）

记忆流水线以本地 SQLite 作为事件账本：Hook 事件先落盘、再异步提取，模型离线不会丢失采集记录。

- **Codex、Claude Code、Qoder**：可在「记忆中心 → 记忆采集」分别安装 / 卸载本机 Hook；端口和鉴权跟随「外部触发」配置
- **WorkBuddy**：不写其 Claude Code 配置避免重复采集；可通过标准遥测端点提交已聚合的会话 / 用量数据
- **Token 口径**：Codex、Claude、WorkBuddy 从本机转录读取真实用量；转录未提供完整供应商用量的来源显示明确标记的本地估算；零散 Hook 事件只保留审计记录不重复累计，适配器可用 `session_usage` 以真实最终值覆盖估算

标准遥测端点：`POST http://127.0.0.1:<hook-port>/telemetry/events/{codex|workbuddy|claude|qoder}`

```json
{
  "session_id": "stable-session-id",
  "event": "session_usage",
  "cwd": "D:/Github-repo/example",
  "usage": { "input_tokens": 120, "output_tokens": 48, "cached_tokens": 60 },
  "usage_scope": "session"
}
```

`input_tokens` 必须是该会话完整输入总量，`cached_tokens` 仅作缓存命中明细展示（不要再加进总量）；同一 `source + session_id` 后续重报覆盖先前值而非叠加。

<a id="版本更新"></a>

## 🗺️ 版本更新

> **当前版本 `v2.6.2`** — 完整历史变更详见 **[CHANGELOG.md](./CHANGELOG.md)** 与 **[Releases](https://github.com/Zafer-Liu/hivedock/releases/latest)**

**v2.1 – v2.2 重点更新**

- ✅ **后台自动记忆巩固（Memory Dreaming，`v2.2.0`）**——默认关闭的后台 L1 巩固器，支持每日调用/Token/费用预算、分页与审阅组断点保存、前台繁忙让步、跨重启保持暂停状态、1/5/15/30 分钟指数退避重试及全新的梦境管理界面
- ✅ **蜂巢广场（Hive Plaza，`v2.1.0` – `v2.1.3`）**——登录后可发现、获取与发布社区及官方 Skill 卡片，安装必选主题、保留随附脚本并严格仅同步至指定客户端
- ✅ **清洗优化、自动发版与独立官网（`v2.0.1` – `v2.2.0`）**——优化记忆清洗分组、预算、暂停/恢复界面与转录体积限制；接入 Semantic Release 自动更新 Changelog 与多平台打包发布；独立官网正式上线 **[easysi.si](https://easysi.si)**

**v2.0.0 重点更新**

- ✅ **品牌全面升级为 HiveDock**（`Zafer-Liu/hivedock`）——全新图标、蜂巢浅色/暗金主题、实时事件驱动的客户端采集与记忆分发拓扑图、动态演示素材，以及内置共享记忆 MCP `hivedock-memory`（自动兼容既有配置与本地/云端数据目录）
- ✅ **历史明细归档、安全收缩与写入止血（SQLite v11）**——支持将超期 `PostToolUse` 载荷与 MCP 注入详情压缩外置到本地 Zstd 分片并透明回读，提供 SHA-256 校验、还原回库、孤儿清理、2.2 倍磁盘预算保护的手动 `VACUUM` 与默认关闭的前台让出后台定时归档；同时在 Hook 写入侧瘦身 `PostToolUse`，让记忆提取聚焦用户对话与助手回复
- ✅ **记忆分页浏览、架构精简与文案审校（SQLite v10）**——覆盖索引分页加载、置顶仅刷新已加载排名、2s/10s/120s 轮询分离、模块化拆分前后端大文件、彻底下线遗留 MindMemOS sidecar 与零引用依赖，并清理界面冗余修饰与内部层级代号
- ✅ **全新官网主页与独立帮助文档中心**（[官网](https://easysi.si) · [帮助文档](https://easysi.si/docs)）——15 篇双语记忆与 MCP 帮助指南及交互式演示
- ✅ **稳定性修复**——修复 Windows 托盘延迟注册与高 DPI 图标适配、交互式语义检索租约瞬时写锁竞争（`BEGIN IMMEDIATE` + 预算内重试）及 MCP 切页状态串态问题

📖 [在线帮助文档](https://easysi.si/docs) · [查看完整更新日志（CHANGELOG.md）](./CHANGELOG.md) · [Releases](https://github.com/Zafer-Liu/hivedock/releases)

---

<a id="faq"></a>

## ❓ FAQ

<details>
<summary><b>🧬 记忆中心相关</b></summary>

<details>
<summary><b>会话一直没有被提取成记忆？</b></summary>

按顺序检查：

1. 记忆提取依赖 LLM：确认 **设置 → 记忆提取** 中至少有一个测试通过的提供商（或已接入 Ollama 本地模型）
2. 打开 **记忆中心 → 待提取记忆**：会话在不在队列里？失败原因是什么？（失败信息附带模型原始输出，可直接诊断）
3. 确认对应 Agent 的 Hook 已安装，或其转录目录配置正确
4. 失败的会话可在面板中手动重跑

</details>

<details>
<summary><b>L3 长期 Profile 修改后没生效？</b></summary>

L3 采用「草案 → 人工发布」闸门：草案必须点击 **确认发布** 才会注入；已发布的 L3 可直接编辑，保存即生效。若 MCP 检索不到新内容，确认宿主的共享记忆 MCP 处于已连接状态。

</details>

<details>
<summary><b>L2 / L3 多久刷新一次？</b></summary>

按计划自动刷新，不用点按钮：应用每半小时检查一次——有新记忆且到达设置间隔（L2 默认 7 天、L3 默认 30 天）才重建。在 **设置 → 记忆定时重算** 可调间隔或关闭；每次后台运行都记录在记忆注入页。

</details>

<details>
<summary><b>云保险库同步冲突了怎么办？</b></summary>

本地 SQLite 永远权威，云端不可达不影响注入。冲突时应用弹出对话框由你选择保留哪侧；服务端只存 AES-256-GCM 密文，无法读取或篡改内容。

</details>

</details>

<details>
<summary><b>⚙️ 安装与运行相关</b></summary>

<details>
<summary><b>Windows 安装包提示"未知发布者"？</b></summary>

点「更多信息」→「仍要运行」——安装包未做 Microsoft 代码签名，属正常现象。

</details>

<details>
<summary><b>macOS 提示"无法验证开发者"？</b></summary>

```bash
xattr -d com.apple.quarantine /Applications/HiveDock.app
```

或右键应用 → 「打开」→ 再点「打开」。

</details>

<details>
<summary><b>开发模式 npm run dev 报端口占用？</b></summary>

开发端口为 **1420**（避开 Vite 默认的 5173）：

```powershell
netstat -ano | findstr :1420
taskkill /PID <PID> /F
```

</details>

<details>
<summary><b>应用更名 / 更新后共享记忆 MCP 失效了？</b></summary>

更名安装会改变可执行文件路径，Agent 配置里记录的旧路径随之失效。到 **记忆中心 → 记忆注入** 对受影响宿主重新点一次「连接」即可恢复；此后同版本就地更新不再受影响。

</details>

</details>

---

<a id="参与贡献"></a>

## 🤝 参与贡献

欢迎提交 PR 或 Issue（完整规范详见 [CONTRIBUTING.md](./CONTRIBUTING.md)）：

1. **Fork** 本仓库
2. 创建特性分支 (`git checkout -b feature/amazing-feature`)
3. 提交更改 (`git commit -m 'feat: add amazing feature'`)
4. 推送 (`git push origin feature/amazing-feature`)
5. 提交 **Pull Request**

**Commit 与 PR 标题规范（推送/合并到 `main` 即生效，由 Semantic Release 自动发版）：**

- `fix: ...` / `perf: ...` / `revert: ...` → 自动发 **Patch** 版（`x.y.Z`）
- `feat: ...` → 自动发 **Minor** 版（`x.Y.0`）
- `feat!: ...` 或正文含 `BREAKING CHANGE:` → 自动发 **Major** 版（`X.0.0`）
- `chore:` / `docs:` / `ci:` / `refactor:` / `style:` / `test:` / `build:` → **不触发发版**

> Squash Merge 时将以 PR 标题作为 `main` 上的提交信息，请同步遵循上述规范；版本号与 `CHANGELOG.md` 由 CI 自动更新，无需手动修改。

Bug 报告或功能建议：[Issues](https://github.com/Zafer-Liu/hivedock/issues) · 社区交流：[Discord 交流群](https://discord.gg/37qjgNskwm)。开发环境搭建见[从源码构建](#安装)。

---

<a id="license"></a>

## 📄 License

[Apache 2.0](LICENSE)

---

<div align="center">

## ⭐ 项目目标

**为你电脑上的每一个 AI 编程 Agent，装上同一份大脑与装备库。**

</div>
