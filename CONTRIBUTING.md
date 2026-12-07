# 贡献与 PR 规范 / Contributing Guidelines

感谢为 **HiveDock** 贡献代码！提交 Pull Request 前请遵循以下规范。

Thank you for contributing to **HiveDock**! Please follow the guidelines below before submitting a Pull Request.

## Commit 与 PR 标题规范（推送到 `main` 即生效） / Commit & PR Title Conventions (Effective on Push to `main`)

本仓库使用 **Semantic Release**（基于 [Conventional Commits](https://www.conventionalcommits.org/)）自动管理版本、更新 `CHANGELOG.md`、同步全项目版本号并构建发布多平台安装包。

This repository uses **Semantic Release** (based on [Conventional Commits](https://www.conventionalcommits.org/)) to automatically manage versioning, update `CHANGELOG.md`, synchronize version numbers across the project, and build/publish multi-platform installers.

合并或推送到 `main` 分支后，按以下规则自动判定发版 / After merging or pushing to the `main` branch, releases are automatically determined by the following rules:

- `fix: ...` / `perf: ...` / `revert: ...` → 自动发 **Patch** 版（`x.y.Z`） / Triggers a **Patch** release (`x.y.Z`)
- `feat: ...` → 自动发 **Minor** 版（`x.Y.0`） / Triggers a **Minor** release (`x.Y.0`)
- `feat!: ...` 或正文含 `BREAKING CHANGE:` / `feat!: ...` or `BREAKING CHANGE:` in the body → 自动发 **Major** 版（`X.0.0`） / Triggers a **Major** release (`X.0.0`)
- `chore:` / `docs:` / `ci:` / `refactor:` / `style:` / `test:` / `build:` → **不触发发版** / **Does not trigger a release**

### 注意事项 / Important Notes

1. **Squash Merge 时以 PR 标题为准 / PR Title Applies on Squash Merge**
   使用 Squash and merge 合并 PR 时，PR 标题会成为 `main` 分支的提交信息，因此 PR 标题也请按上述格式编写（例如 `feat(mcp): add health check`）。
   When merging a PR via Squash and merge, the PR title becomes the commit message on `main`. Please format your PR title following the conventions above (e.g., `feat(mcp): add health check`).

2. **不要手动改版本号与 `CHANGELOG.md` / Do Not Manually Edit Version Numbers or `CHANGELOG.md`**
   Semantic Release 会在通过 CI 检查后自动更新 `CHANGELOG.md`、`README.md`、`README_ZH.md`、`package.json`、`frontend/package.json`、`frontend/src/App.tsx`、`src-tauri/tauri.conf.json`、`Cargo.toml` / `Cargo.lock` 等全部版本位置并打 Tag。
   Once CI checks pass, Semantic Release will automatically update all version references—including `CHANGELOG.md`, `README.md`, `README_ZH.md`, `package.json`, `frontend/package.json`, `frontend/src/App.tsx`, `src-tauri/tauri.conf.json`, and `Cargo.toml` / `Cargo.lock`—and create a Git tag.

3. **非发版改动请明确使用不触发发版的前缀 / Use Non-Release Prefixes for Non-Release Changes**
   文档调整请用 `docs:`，代码整理请用 `refactor:`，CI/脚本调整请用 `ci:` 或 `chore:`，避免触发不必要的构建与发版。
   Use `docs:` for documentation updates, `refactor:` for code refactoring, and `ci:` or `chore:` for CI/script changes to avoid triggering unnecessary builds and releases.

## 本地验证命令 / Local Verification Commands

```bash
npm run frontend:check
npm run rust:test
npm run test:mcp
npm run test:installer
