# Aperturea 本地协作规则

## 版本号规则

- 每次准备对外发布的用户可见功能更新、行为变化、性能改进或修复，都必须提升一个版本号。仅文档整理或主页内容调整可以先合并，等下一次产品 Release 一起递增。
- 默认使用三段式预览版本递增：`0.0.1` → `0.0.2` → `0.0.3` → `0.0.4`。
- 用户明确指定版本号时，以用户指定的版本号为准。
- 版本更新必须同步修改根目录 `Cargo.toml` 的 `[workspace.package]` 版本、`installer/lumaview.iss` 默认版本、`CHANGELOG.md`，并创建对应的 Git tag 和 GitHub Release。
- 每个 Release 必须包含中英文或至少清晰可核对的发版日志、已知限制、构建产物和 SHA256 校验值（如果有可发布构建产物）。
- 不能只修改 UI 或代码后继续沿用旧版本号，也不能把多个用户可见更新积压到一次无说明的大版本发布中。
- 如果更新检查、下载和安装链路尚未完成，不要为了“看起来有新版本”提前发布递增版本。先把更新能力和回滚路径做完整，再发布下一个版本。

## 交付检查

版本发布前至少运行：

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-layers.ps1
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
git diff --check
```

如果构建安装包，还要运行 `scripts/package-release.ps1` 并确认 ZIP、安装程序和 `SHA256SUMS.txt` 均存在。
