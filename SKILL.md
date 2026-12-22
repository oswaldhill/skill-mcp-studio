---
name: skill-mcp-studio
description: >
  Audit and safely align installed IDEs and agents against a shared Skills
  repository and declared MCP endpoints. Verify installation evidence, Skills
  links, MCP configuration, live capabilities, DSH profiles, unused skills and
  recovery state, then repair or roll back through typed Rust services.
---

# Skill MCP Studio

使用一个注册表与一套报告分别回答：

1. IDE 或 Agent 是否真实安装；
2. 它的 Skills 路径是否指向统一技能库；
3. 它是否配置了当前 MCP 端点；
4. 端点是否完成初始化并暴露所需能力；
5. Skills 是否长期未被使用、启停是否一致；
6. 变更是否有可验证备份与回滚证据。

MCP 配置、连通性、技能启停与 DSH 插件状态分别报告，不混为一谈。

## 端点与凭据

`config.yaml` 保存 endpoint profile 与 `active_profile`。凭据来源通过 `auth_mode`
声明：`token`、`env`、`keychain`、`file`。引用型模式只写入引用，不把明文写入客户端
配置；探活时再解析，解析失败报告凭据错误而非网络错误。

```bash
skill-mcp-studio-cli --list-profiles
skill-mcp-studio-cli --profile generic-http --management --format json
skill-mcp-studio-cli --auth-secret-status all
```

## 安全流程

### 只读审计

```bash
skill-mcp-studio-cli --full
skill-mcp-studio-cli --diagnose --format json
skill-mcp-studio-cli --list-skill-states
skill-mcp-studio-cli --skill-cleanup-preview --format json
```

无参数执行与 `--full` 均为只读，不隐含拉取、清理、提交、推送或修复。

### 写入前检查

```bash
skill-mcp-studio-cli --setup-all --dry-run
skill-mcp-studio-cli --fix-mcp --dry-run
skill-mcp-studio-cli --fix-skills --dry-run
skill-mcp-studio-cli --skill-cleanup-apply --cleanup-skills demo --dry-run
```

写入前必须：

1. 检查工作区状态并保留无关改动；
2. 对目标文件生成真实备份；
3. 每次只应用一类变更；
4. 重新解析配置并运行验证；
5. 失败时回滚并保留操作回执。

`--dry-run` 对所有写命令零副作用，并优先于 `--yes`、`--no-interactive` 和 `--push`。

## 核心能力

- **客户端**：声明、自动发现、手动添加三来源；安装态、仅配置态、幽灵条目分离。
- **Skills**：统一目录、symlink 迁移、启停、合并、备份、版本、市场与未使用清理。
- **MCP**：端点库、多客户端挂载、凭据引用、探活、风险分级、修复与条目移除。
- **DSH**：profile 与插件三态、受控安装卸载、敏感备份和本机恢复；ACP 主写入
  `~/.dsh/profiles/acp/cordis.patch.yml`。
- **AI 顾问**：模型命令只登记内存 pending，用户确认后通过 `confirm_ai_egress` 单次
  执行；联网工具通过 `confirm_ai_tool` 单次确认。
- **数据与恢复**：快照、优先队列、配置备份、iCloud 加密备份、WebDAV 同步与操作日志。

## CLI

```text
--management --format json       管理快照
--diagnose --format json         分层诊断
--full                           完整只读审计
--setup-all --dry-run            全量配置预演
--fix-mcp / --fix-skills         备份、原子写、校验与回滚
--skill-cleanup-preview          未使用技能清理预览
--skill-cleanup-apply            按预览 revision 执行清理
--skill-cleanup-snooze           dismiss / restore 提醒状态
--list-skill-states              跨客户端启停矩阵
--audit-skill-states             启停一致性审计
--strict-skill-state             将启停一致性纳入审计结论
```

## 验证

```bash
cargo xtask verify
cargo xtask ci
cargo xtask test-ui
skill-mcp-studio-cli --version
skill-mcp-studio-cli --management --format json
```

## 原生身份与安全边界

原生身份治理与配置、设备认证、Agent 名称、会话身份、任务绑定分别核验。不要把通用
端点探活当作宿主身份证明，也不要自动恢复旧桥接、旧队列或自动重启活动宿主。
