# Parity Baseline

本目录是 v1.0.0 Rust 迁移的长期回归契约，不包含真实用户数据或真实凭据。

- `cli_flags.json`：230 个 v0.60 显式 CLI 参数、`nargs`/`min_args`/`max_args`/`repeat` 等元数据与带 `applies_to`/`one_of`/`requires` 的上下文约束。
- `cli_behavior.json`：分发优先级、格式能力、退出码、dry-run 矩阵、不变契约与 5 个新清理参数。
- `module_map.json`：旧版 86 个模块到 Rust crate/模块的逐符号映射、依赖方向、fixture ID 与目标路径映射；`new_apis` 分别记录 `(crate, rust)` 与 `(implemented_by, implemented_by_rust)`，例如 `sms-ai::advisor` 端口由 `sms-engine::ai_host` 实现。
- `expected_changes.json`：26 项 v1.0 有意变化；每项必须真实不同于旧行为并有断言测试。
- `test_migration_map.json`：176 个旧测试文件、2,791 个测试方法、6 个辅助文件与 JS/组件资产的逐项迁移映射；迁移完成后原文件已退场，映射作为审计证据长期保留。
- `tauri_commands.json`：v1.0 的 167 个类型化 Tauri 命令、343 个请求/响应 DTO 类型、错误类型、权限名与所有当前界面 CLI 参数的类型化映射。
- `data_paths.json`：v0.60 源码/安装态真实路径与 v1.0 AppPaths 规则。
- `golden/*.json`：冻结的行为与文件树/字节输出。
- `golden/README.md`：POSIX 参考黄金、Windows 无符号链接权限时的显式跳过规则与禁止覆盖约束。
- `performance/`：固定语料与三平台性能基线；v0.60 无清理命令，清理预览以 `--skill-usage` 全日志扫描为基线。
- `skip_baselines/`：三平台 Rust/Node/Chrome 预期 skip、ignore 与无法解析即失败规则。
- `tool_versions.json`：Rust/Tauri/Node/npm skills/Chrome/WiX/NSIS/审计工具、Linux 基线、历史性能基线参考依赖以及 Git/pnpm 最低兼容版本策略的唯一版本清单。

迁移期采集脚本已随 v1.0 切换删除；契约检查已迁入 `xtask/src/doc_checks.rs` 并由
`cargo xtask verify` 执行。`parity/` 与 `fixtures/parity/` 长期保留给 Rust 测试。
