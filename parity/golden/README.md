# Platform Golden Reference

`parity/golden/*.json` 是 v0.60.0 Python 参考实现的长期兼容黄金输出。

- JSON 和夹具统一使用 UTF-8、LF 换行；Windows 文本模式不得改写已提交黄金文件。
- 所有子进程固定 `PYTHONUTF8=1`、`PYTHONIOENCODING=utf-8`，文本捕获使用 UTF-8；路径归一同时覆盖 POSIX/Windows 分隔符以及 canonical/未解析临时根，避免临时目录符号链接或平台差异造成黄金漂移。
- 文件树中的 POSIX mode 只取固定 `mode_hints`（未列出的目录/文件按 0755/0644），不读取主机 umask 或真实 `stat`；DSH v0.60 备份固定按 `0644` 记录，v1.0 要求改为 `0600`。
- iCloud 样本使用内嵌公开向量，不调用 OpenSSL；`schema2_v060.json` 的 `payload` 保留 v0.60 `openssl enc -base64` 的 64 列换行与结尾 LF，Task 1 校验结构、`Salted__`/块对齐与预计算明文 SHA-256，Task 12 再用原样 `core/cloud_backup._decrypt` 与 Rust 解密共同验证。
- `skills.json` 与 `security.json` 依赖目录/文件符号链接行为。Windows runner 在 `CreateSymbolicLink` 不可用时必须显式跳过这两项重算，保留仓库中的 POSIX 参考黄金并记录原因；不得用空结果或平台差异覆盖。
- Windows runner 具备符号链接权限时仍执行同一采集逻辑，`--write` 只写回预期生成物，`--check` 按字节比较。
