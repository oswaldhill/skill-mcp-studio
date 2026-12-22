# Parity Fixtures

本目录保存 v1.0.0 Rust 切换使用的合成输入树。所有文件均为公开测试数据：

- 使用 `.invalid`/`.example` 域名与占位符 `TEST_ONLY_PLACEHOLDER`，不含真实账号、域名或凭据。
- `data/icloud/schema2_v060.json` 是用公开测试向量密钥与固定盐生成的 v0.60 schema 2 密文样本，保留 OpenSSL `-base64` 的 64 列换行与结尾 LF；`data/data_cases.json` 记录其预计算明文 SHA-256，Task 12 用 v0.60 `core/cloud_backup._decrypt` 与 Rust 解密共同验证，仅用于格式兼容测试。
- 符号链接、临时权限和写后目录树由测试在临时目录中物化，不在 Git 中保存平台相关链接。
- `manifest.json` 记录本目录非清单文件的 SHA-256；`capture_python_baseline.py --check` 会校验。

Rust 测试直接读取此目录；Task 24 的 `cargo xtask parity` 与各领域测试负责执行真实落盘、回滚与跨平台场景。
