# 贡献与 PR 规范 / Contributing Guidelines

感谢为 **HiveDock** 贡献代码！提交 Pull Request 前请遵循以下规范。

## Commit 与 PR 标题规范（推送到 `main` 即生效）

本仓库使用 **Semantic Release**（基于 [Conventional Commits](https://www.conventionalcommits.org/)）自动管理版本、更新 `CHANGELOG.md`、同步全项目版本号并构建发布多平台安装包。

合并或推送到 `main` 分支后，按以下规则自动判定发版：

- `fix: ...` / `perf: ...` / `revert: ...` → 自动发 **Patch** 版（`x.y.Z`）
- `feat: ...` → 自动发 **Minor** 版（`x.Y.0`）
- `feat!: ...` 或正文含 `BREAKING CHANGE:` → 自动发 **Major** 版（`X.0.0`）
- `chore:` / `docs:` / `ci:` / `refactor:` / `style:` / `test:` / `build:` → **不触发发版**

### 注意事项

1. **Squash Merge 时以 PR 标题为准**：使用 Squash and merge 合并 PR 时，PR 标题会成为 `main` 分支的提交信息，因此 PR 标题也请按上述格式编写（例如 `feat(mcp): add health check`）。
2. **不要手动改版本号与 `CHANGELOG.md`**：Semantic Release 会在通过 CI 检查后自动更新 `CHANGELOG.md`、`README.md`、`README_ZH.md`、`package.json`、`frontend/package.json`、`frontend/src/App.tsx`、`src-tauri/tauri.conf.json`、`Cargo.toml` / `Cargo.lock` 等全部版本位置并打 Tag。
3. **非发版改动请明确使用不触发发版的前缀**：文档调整请用 `docs:`，代码整理请用 `refactor:`，CI/脚本调整请用 `ci:` 或 `chore:`，避免触发不必要的构建与发版。

## 本地验证命令

```bash
npm run frontend:check
npm run rust:test
npm run test:mcp
npm run test:installer
```
