"""CLI 参数解析器（A1：从 scan.py 抽出，缓解 god-function）。

拆分动机：``build_parser`` 原先在 ``scan.py`` 里长 **803 行**，任何新增 flag
都要在这个巨型函数里定位插入点。抽出后 ``scan.py`` 只负责分发。

约束（改这里时须同时满足）：
- ``allow_abbrev=False`` 是安全边界的一部分 —— Tauri 侧 ``run_cli`` 按「裸标志」
  比对拒绝重定向参数，argparse 的前缀缩写可绕过它，两边必须一起关掉；
- 参数顺序即 ``--help`` 的展示顺序，改动会影响文档与用户习惯；
- 与本模块对应的行为基线：``tests/test_cli_parser_surface.py`` 会比对 flag 全集。
"""

from __future__ import annotations

import argparse


def build_parser() -> argparse.ArgumentParser:
    """Construct the full CLI argument parser (A-7: 从 main() 抽出，拆分 god-function)."""
    parser = argparse.ArgumentParser(
        # 关闭前缀缩写：argparse 默认允许 `--prof` 这类简写，而它会被解析成
        # `--profile` —— 一个被安全边界明令拒绝的重定向参数（Tauri 侧的
        # run_cli 按「裸标志」比对，缩写形式可绕过）。两边一起关掉才成立。
        allow_abbrev=False,
        # 自定义 usage（F1，2026-11-29）：argparse 自动生成的 usage 会把 **214 个
        # flag 全部平铺**，占 93 行 / `--help` 全文 451 行的 21%，读者在第一屏
        # 看不到任何说明。这里只给「三类主用法 + 一句指向」——
        # 完整参数仍在下方逐条列出（`--help` 的可检索性不受影响），
        # 而 usage 只承担「这是什么工具、大致怎么用」。
        usage=(
            "scan.py [模式] [选项]\n"
            "       scan.py --full | --skills --mcp | --setup-all\n"
            "       scan.py --management --format json   # 管理台快照\n"
            "\n完整参数见下方分组列表（按 <名称> 检索更快）。"
        ),
        description="Skill MCP Studio - IDE/Agent Skills 统一化与 Hermes MCP 接入管理工具",
        formatter_class=argparse.RawDescriptionHelpFormatter,
        epilog="""
示例:
  python3 scan.py                             # 扫描并输出控制台报告
  python3 scan.py --sync                      # 扫描前同步 git 仓库
  python3 scan.py --analyze                   # 包含 Skills 分布分析
  python3 scan.py --clean                     # 包含临时文件清理
  python3 scan.py --report                    # 生成 Markdown 报告文件
  python3 scan.py --fix                       # 自动修复（备份 + 创建 symlink）
  python3 scan.py --fix --dry-run             # 预览模式（不实际修改）
  python3 scan.py --setup-all                  # 设置并检查所有已安装 IDE/Agent
  python3 scan.py --full                      # 完整只读检查 + MCP 探测 + 报告
  python3 scan.py --hermes                    # 检查各工具 Hermes 网关接入状态
  python3 scan.py --unified-dir /path         # 指定统一目录
  python3 scan.py --list-skill-states         # 只读列出各客户端技能启停状态
  python3 scan.py --audit-skill-states        # 只读审计启停一致性（漂移/生效/幂等）
  python3 scan.py --enable-skill tdai --dry-run   # 预览启用某技能
  python3 scan.py --disable-skill tdai --client "Cursor"  # 禁用指定客户端的某技能
  python3 scan.py --migrate-skill-links --dry-run  # 预览 root→逐技能链接迁移
  python3 scan.py --migrate-skill-links --client "WorkBuddy"  # 迁移单个客户端
        """.strip()
    )

    parser.add_argument(
        "--report", action="store_true",
        help="生成 Markdown 报告文件（scan-report.md）"
    )
    parser.add_argument(
        "--fix", action="store_true",
        help="自动修复（备份原目录 + 创建 symlink）"
    )
    parser.add_argument(
        "--dry-run", action="store_true",
        help="预览模式：显示将要执行的操作，但不实际修改"
    )
    parser.add_argument(
        "--unified-dir", type=str, default=None,
        help="指定统一的 skills 仓库路径（覆盖配置文件）"
    )
    parser.add_argument(
        "--discover", action="store_true",
        help="启用自动发现新工具（覆盖配置文件）"
    )
    parser.add_argument(
        "--config", type=str, default=None,
        help="指定配置文件路径"
    )
    # === 新增参数 ===
    parser.add_argument(
        "--sync", action="store_true",
        help="同步：扫描前执行 git pull 同步"
    )
    parser.add_argument(
        "--analyze", action="store_true",
        help="分析：扫描完成后进行 Skills 分布分析并给出整理建议"
    )
    parser.add_argument(
        "--clean", action="store_true",
        help="清理：交互式提交未提交文件 + 清理临时文件，确保工作区干净"
    )
    parser.add_argument(
        "--full", action="store_true",
        help="完整只读模式：Skills + MCP + 端点探测 + 报告"
    )
    parser.add_argument(
        "--hermes", action="store_true",
        help="[已废弃] 旧 Hermes 通道检查，已并入 --mcp 统一检查的 legacy_channels 输出",
    )
    parser.add_argument(
        "--ai-memory", action="store_true",
        help="[已废弃] 旧 ai-memory 通道检查，已并入 --mcp 统一检查",
    )
    parser.add_argument(
        "--fix-ai-memory", action="store_true",
        help="[已废弃] 请改用 --fix-mcp 统一修复（本 flag 仅作为别名转发）",
    )
    parser.add_argument(
        "--no-interactive", action="store_true",
        help="非交互模式：跳过所有用户确认，自动处理所有变更"
    )
    parser.add_argument(
        "--push", action="store_true",
        help="推送：清理完成后自动 git push 到远程仓库"
    )
    parser.add_argument(
        "--update", action="store_true",
        help="版本检查：检查每个 skill 是否有远程更新，列出当前版本和最新版本"
    )
    parser.add_argument(
        "--scan-only", action="store_true",
        help="仅执行基础扫描 + 路径验证 + 变更追踪（不执行其他操作）"
    )
    parser.add_argument("--skills", action="store_true", help="检查 IDE/Agent Skills 统一状态")
    parser.add_argument("--mcp", action="store_true", help="检查单一 Hermes MCP 配置")
    parser.add_argument("--probe-mcp", action="store_true", help="执行 MCP initialize 和 tools/list")
    parser.add_argument(
        "--endpoint-status", action="store_true",
        help="单独检查端点连通性（真探活；与配置审计无关，不影响审计退出码）",
    )
    parser.add_argument("--fix-skills", action="store_true", help="修复 Skills 路径（兼容 --fix）")
    parser.add_argument("--fix-mcp", action="store_true", help="写入统一 Hermes MCP 配置（带备份）")
    parser.add_argument(
        "--setup-all", action="store_true",
        help="一键设置并检查所有已安装 IDE/Agent 的 Skills 和统一 MCP",
    )
    parser.add_argument(
        "--remove-legacy-mcp",
        action="store_true",
        help="直接备份并移除旧 Hermes/legacy MCP 条目（纯删除，配合 --client 定向清理单个客户端）",
    )
    parser.add_argument(
        "--snapshot", action="store_true",
        help="产出持久化快照 data/last_snapshot.yaml 并与上次对比（4 维度变更检测，只读不探活）",
    )
    parser.add_argument(
        "--ignore-change", type=str, default=None, metavar="DIM:NAME:TYPE",
        help="把一条变更加入忽略清单（幂等）；配合 --snapshot 后按提示的维度/名称/类型填写",
    )
    parser.add_argument(
        "--unignore-change", type=str, default=None, metavar="DIM:NAME:TYPE",
        help="从忽略清单移除一条变更",
    )
    parser.add_argument(
        "--list-ignored", action="store_true",
        help="列出当前忽略清单（支持 --format json）",
    )
    parser.add_argument(
        "--prune-ignored", action="store_true",
        help="清除忽略清单里「当前快照已不再报告」的条目（显式执行，避免误清）",
    )
    parser.add_argument(
        "--set-setting", type=str, default=None, metavar="KEY=VALUE",
        help="设置 config.yaml 的 settings 段键值（如 patrol_enabled=true / patrol_interval_minutes=30），带备份",
    )
    parser.add_argument(
        "--get-setting", type=str, default=None, metavar="KEY",
        help="读取 config.yaml 的 settings 段键值后退出",
    )
    parser.add_argument(
        "--set-active-profile", type=str, default=None, metavar="KEY",
        help="设置活动 endpoint profile（空字符串清除），写入 overlay 带备份",
    )
    parser.add_argument(
        "--set-auto-discover", type=str, default=None, metavar="KEY=VALUE",
        help="设置 auto_discover 段字段（目前仅 enabled=true|false），写入 overlay 带备份",
    )
    parser.add_argument(
        "--export-config", type=str, default=None, metavar="PATH|icloud",
        help="导出配置为单 JSON（生效视图 + 端点库 auth_token 脱敏 + 自动发现清单）；"
             "icloud 别名解析为 iCloud Drive 固定路径（仅 macOS）",
    )
    parser.add_argument(
        "--skip-discovered", action="store_true",
        help="配合 --export-config：省略 discovered_tools 段（目标机自行重新发现）",
    )
    parser.add_argument(
        "--import-config", type=str, default=None, metavar="PATH|icloud",
        help="合并导入配置导出包（导入值优先、不删除本地键；按正典通道分流写 "
             "overlay / trunk / discovered，导入前自动备份）",
    )
    # iCloud 完整备份（2026-11-16）：与 --export-config 分工见 core/cloud_backup.py
    # —— 导出脱敏用于换机分享，备份含密钥用于灾难恢复。
    parser.add_argument(
        "--icloud-backup", action="store_true",
        help="把配置与数据（config.yaml + data/ 下的 overlay/discovered/sources/token）"
             "备份到 iCloud Drive（仅保留最新一份，自动清理旧份；仅 macOS；内容加密）",
    )
    parser.add_argument(
        "--list-icloud-backups", action="store_true",
        help="列出 iCloud 上的备份（新的在前）",
    )
    parser.add_argument(
        "--restore-icloud-backup", type=str, default=None, metavar="ID|PATH",
        help="按备份恢复配置与数据（写前对每个文件生成 .bak-<ts>）",
    )
    parser.add_argument(
        "--prune-icloud-backups", action="store_true",
        help="删除超出保留份数的旧备份（配合 --keep，默认 1）",
    )
    parser.add_argument(
        "--icloud-backup-status", action="store_true",
        help="只读汇总：备份目录、份数、总字节、最近一份时间",
    )
    parser.add_argument(
        "--keep", type=int, default=7, metavar="N",
        help="配合 --prune-icloud-backups：保留最近 N 份（默认 1）",
    )
    parser.add_argument(
        "--profile", type=str, default=None,
        help="指定 endpoint profile（覆盖 config.yaml 的 active_profile）",
    )
    parser.add_argument(
        "--list-profiles", action="store_true",
        help="列出 config.yaml 中可用的 endpoint profiles 后退出",
    )
    parser.add_argument(
        "--all-profiles", action="store_true",
        help="遍历全部 profile，输出跨 profile 汇总报告（与 --profile 互斥）",
    )
    parser.add_argument(
        "--format", type=str, default=None,
        choices=["table", "csv", "json", "md"],
        help="机读报告格式：table（默认，人类报告）/ csv / json / md；"
             "配合 --all-profiles 输出跨 profile 汇总，单独使用输出单 profile 快照",
    )
    # === 阶段四：按需加载与启停（L5） ===
    parser.add_argument(
        "--enable-skill", type=str, default=None, metavar="SKILL",
        help="启用指定技能（缺省作用于全部 per_skill 形态客户端；写操作，支持 --dry-run）",
    )
    parser.add_argument(
        "--disable-skill", type=str, default=None, metavar="SKILL",
        help="禁用指定技能（缺省作用于全部 per_skill 形态客户端；写操作，支持 --dry-run）",
    )
    parser.add_argument(
        "--client", type=str, default=None, metavar="CLIENT",
        help="限定启停/迁移/列表/修复/清理作用于指定客户端（配合 --enable-skill/--disable-skill/--migrate-skill-links/--list-skill-states/--fix-skills/--fix-mcp/--remove-legacy-mcp）",
    )
    parser.add_argument(
        "--audit-skill-states", action="store_true",
        help="只读审计跨客户端启停一致性（漂移 + 禁用生效 + 回滚幂等）",
    )
    parser.add_argument(
        "--list-skill-states", action="store_true",
        help="只读列出各客户端技能启停状态矩阵",
    )
    parser.add_argument(
        "--strict-skill-state", action="store_true",
        help="把启停一致性纳入 result_ok（与 --audit-skill-states 或 --full 同用）",
    )
    parser.add_argument(
        "--migrate-skill-links", action="store_true",
        help="把 root 形态客户端迁移为逐技能 symlink（解锁单技能启停；写操作，支持 --dry-run/--client）",
    )
    # === 阶段五（通用管理台）：端点库 CRUD 与挂载调整、客户端发现/清单 ===
    parser.add_argument(
        "--list-endpoints", action="store_true",
        help="列出端点库（endpoint key / name / url / transport）后退出",
    )
    parser.add_argument(
        "--add-endpoint", type=str, default=None, metavar="KEY",
        help="新增/覆盖端点库条目（配合 --endpoint-name/--endpoint-url/--endpoint-required-yaml）",
    )
    parser.add_argument(
        "--remove-endpoint", type=str, default=None, metavar="KEY",
        help="从端点库删除条目（写操作，支持 --dry-run）",
    )
    parser.add_argument(
        "--update-endpoint", type=str, default=None, metavar="KEY",
        help="更新端点 url/name（配合 --set-url/--set-name）",
    )
    parser.add_argument(
        "--endpoint-name", type=str, default=None,
        help="配合 --add-endpoint：端点的 MCP server name（正典名）",
    )
    parser.add_argument(
        "--endpoint-url", type=str, default=None,
        help="配合 --add-endpoint：端点的 URL（streamable-http 必填；stdio 可留空）",
    )
    parser.add_argument(
        "--endpoint-arg", action="append", default=None, metavar="ARG",
        help="配合 --add-endpoint（stdio）：command 的参数，可重复多次按顺序追加。"
             "从 MCP registry 安装本地包时用来带 npx/uvx 的包名",
    )
    parser.add_argument(
        "--endpoint-transport", type=str, default=None, choices=["streamable-http", "stdio"],
        help="配合 --add-endpoint：传输类型（默认 streamable-http）",
    )
    parser.add_argument(
        "--endpoint-command", type=str, default=None,
        help="配合 --add-endpoint / --test-endpoint：stdio 本地命令（如 npx -y @modelcontextprotocol/server-filesystem）",
    )
    parser.add_argument(
        "--set-command", type=str, default=None,
        help="配合 --update-endpoint：替换 stdio 本地命令",
    )
    parser.add_argument(
        "--endpoint-required-yaml", type=str, default=None,
        help="配合 --add-endpoint：JSON 字符串形式的能力组映射 {group: [tool...]}",
    )
    parser.add_argument(
        "--set-url", type=str, default=None,
        help="配合 --update-endpoint：替换 url",
    )
    parser.add_argument(
        "--set-name", type=str, default=None,
        help="配合 --update-endpoint：替换 server name",
    )
    parser.add_argument(
        "--endpoint-auth-token", type=str, default=None,
        help="配合 --add-endpoint / --update-endpoint / --test-endpoint：认证 Token（Bearer，明文存进端点库）",
    )
    parser.add_argument(
        "--endpoint-auth-mode", type=str, default=None, choices=["token", "env", "keychain", "file"],
        help="配合 --add-endpoint / --update-endpoint / --test-endpoint：凭据来源。"
             "token=明文现行为（默认）；env=环境变量；keychain=系统钥匙串；file=本机凭据文件。"
             "引用型模式只写引用进客户端配置，明文不落盘。",
    )
    parser.add_argument(
        "--endpoint-auth-env", type=str, default=None, metavar="VAR",
        help="配合 --endpoint-auth-mode env：读取 token 的环境变量名（默认 HERMES_MCP_AUTH_TOKEN）",
    )
    parser.add_argument(
        "--endpoint-auth-keychain", type=str, default=None, metavar="SERVICE",
        help="配合 --endpoint-auth-mode keychain：钥匙串条目的服务名（如 hermes-unified-mcp）",
    )
    parser.add_argument(
        "--endpoint-auth-keychain-account", type=str, default=None, metavar="ACCOUNT",
        help="配合 --endpoint-auth-keychain：钥匙串条目账户名（默认当前用户名）",
    )
    parser.add_argument(
        "--endpoint-auth-file", type=str, default=None, metavar="PATH",
        help="配合 --endpoint-auth-mode file：存放 token 的文件路径（建议 0600）",
    )
    parser.add_argument(
        "--auth-secret-status", type=str, default=None, metavar="KEY",
        help="只读：报告端点凭据来源与是否取得到（脱敏，绝不回显明文）。KEY=all 报告全部端点",
    )
    parser.add_argument(
        "--check-credential", action="store_true",
        help="配合 --auth-secret-status：真正读取一次凭据（钥匙串会弹系统授权），"
             "用于确认「存了且取得出来」；默认只检查存在性",
    )
    parser.add_argument(
        "--set-auth-secret", type=str, default=None, metavar="KEY",
        help="写操作：把凭据存进声明的来源。配合 --endpoint-auth-mode keychain 写系统钥匙串，"
             "file 写凭据文件；值从配对的 --endpoint-auth-token 读取（空=删除）",
    )
    parser.add_argument(
        "--test-endpoint", type=str, default=None, metavar="KEY",
        help="探测指定端点：MCP initialize + tools/list（支持 --endpoint-auth-token）",
    )
    parser.add_argument(
        "--attach-endpoints", type=str, default=None, metavar="KEY[,KEY...]",
        help="设置客户端 mcp_attach（配合 --client；写操作，支持 --dry-run）",
    )
    parser.add_argument(
        "--remove-mcp-entry", type=str, default=None, metavar="KEY[,KEY...]",
        help="移除指定 MCP 条目（配合 --client；高风险条目需 --force-high-risk；支持 --dry-run）",
    )
    parser.add_argument(
        "--remove-mcp-class", type=str, default=None,
        choices=["attached", "legacy", "unmanaged"],
        help="按分类批量清理 MCP 条目（配合 --client；默认跳过高风险，需 --include-high-risk）",
    )
    parser.add_argument(
        "--force-high-risk", action="store_true",
        help="配合 --remove-mcp-entry：允许删除疑似客户端自带的条目",
    )
    parser.add_argument(
        "--include-high-risk", action="store_true",
        help="配合 --remove-mcp-class：批量清理时纳入疑似客户端自带的条目",
    )
    parser.add_argument(
        "--list-config-backups", action="store_true",
        help="只读列出该客户端配置的历史备份（配合 --client）",
    )
    parser.add_argument(
        "--restore-config-backup", type=str, default=None, metavar="PATH",
        help="从备份还原该客户端配置（配合 --client；整文件覆盖；支持 --dry-run）",
    )
    # === 约束文件（AGENTS.md / CLAUDE.md 等，v0.37.7）===
    parser.add_argument(
        "--list-rules", action="store_true",
        help="只读：列出各客户端的主要约束文件（AGENTS.md / CLAUDE.md / GEMINI.md …）状态",
    )
    parser.add_argument(
        "--read-rules", type=str, default=None, metavar="CLIENT",
        help="只读：读取某客户端约束文件内容（目录则列文件清单；配合 --rules-index）",
    )
    parser.add_argument(
        "--write-rules", type=str, default=None, metavar="CLIENT",
        help="写回某客户端约束文件（先备份再原子写；内容来自 --rules-file）",
    )
    parser.add_argument(
        "--rules-file", type=str, default=None, metavar="PATH",
        help="配合 --write-rules：要写入的内容所在文件",
    )
    parser.add_argument(
        "--rules-content", type=str, default=None, metavar="TEXT",
        help="配合 --write-rules：直接传入内容（GUI 用；与 --rules-file 二选一）",
    )
    parser.add_argument(
        "--rules-index", type=int, default=0, metavar="N",
        help="配合 --read-rules / --write-rules：第几个约束路径（默认 0）",
    )
    parser.add_argument(
        "--list-mcp-inventory", action="store_true",
        help="只读列出各客户端当前配置的全部 MCP 条目及分类（attached/legacy/unmanaged）",
    )
    parser.add_argument(
        "--management", action="store_true",
        help="输出三栏管理台管理快照 JSON（IDE/Skills/MCP 三面板；配合 --format json）",
    )
    parser.add_argument(
        "--only", type=str, default=None, metavar="BLOCKS",
        help="配合 --management：只构建指定块（逗号分隔：endpoints/mcp/agents/skills/"
             "mainstream/settings），用于「操作后只刷新该操作影响的内容」，"
             "不重跑整份审计；其中 endpoints 为纯配置读取，可完全跳过技能扫描",
    )
    parser.add_argument(
        "--version", action="store_true",
        help="只读输出应用版本信息 JSON（X.Y.Z + build 数字格式，供「关于」页）",
    )
    parser.add_argument(
        "--add-client", type=str, default=None, metavar="NAME",
        help="手动添加客户端到 discovered 持久化（配合 --client-skills-path/--client-type；写操作，支持 --dry-run）",
    )
    parser.add_argument(
        "--client-skills-path", type=str, default=None,
        help="配合 --add-client：客户端的 skills 目录路径",
    )
    parser.add_argument(
        "--client-type", type=str, default=None,
        help="配合 --add-client：客户端类型（默认 AI Coding Assistant）",
    )
    parser.add_argument(
        "--client-config-path", type=str, default=None,
        help="配合 --add-client：客户端 MCP 配置文件路径（如 ~/.foo/mcp.json）",
    )
    parser.add_argument(
        "--client-mcp-format", type=str, default=None,
        help="配合 --add-client：MCP 配置格式（json/toml/jsonc，默认 json）",
    )
    parser.add_argument(
        "--client-mcp-key-path", type=str, default=None,
        help="配合 --add-client：MCP servers 键路径（如 mcpServers，默认 mcpServers）",
    )
    parser.add_argument(
        "--client-mcp-attach", type=str, default=None,
        help="配合 --add-client：逗号分隔的挂载端点 key（如 hermes-home,generic-http）",
    )
    parser.add_argument(
        "--client-app-bundle", type=str, default=None,
        help="配合 --add-client：安装检测用的 App Bundle 路径（如 /Applications/Foo.app）",
    )
    parser.add_argument(
        "--market", type=str, default=None,
        choices=["sources", "list", "search", "check"],
        help="技能市场（只读）：sources=源可用性 list=已装清单 "
             "search=搜索（需 --market-query）check=检查更新（版本比对，v0.31.0）",
    )
    parser.add_argument(
        "--list-market-sources", action="store_true",
        help="列出市场源清单（v0.31.0：可配置源，默认回落 skills.sh）",
    )
    parser.add_argument(
        "--set-market-source", nargs="+", default=None, metavar=("ID", "KEY=VALUE"),
        help="新增/更新市场源（v0.31.0，upsert）：--set-market-source <id> label=<名> "
             "type=<skills-sh|github-repo> [url=<仓库>] [enabled=<true|false>]",
    )
    parser.add_argument(
        "--remove-market-source", type=str, default=None, metavar="ID",
        help="删除市场源（v0.31.0；默认源 skills.sh 也可删）",
    )
    parser.add_argument(
        "--set-github-token", type=str, default=None, metavar="TOKEN",
        help="设置 GitHub API token（v0.31.0：写 data/github_token，GUI/CLI 一致生效；"
             "空字符串=清除）。提升更新检查配额 60→5000 次/小时",
    )
    parser.add_argument(
        "--get-github-token", action="store_true",
        help="读取 GitHub token 状态（v0.31.0：脱敏显示，只读）",
    )
    parser.add_argument(
        "--force", action="store_true",
        help="配合 --market check：跳过缓存强制刷新（v0.31.0）",
    )
    parser.add_argument(
        "--market-query", type=str, default=None,
        help="配合 --market search：搜索词",
    )
    parser.add_argument(
        "--market-featured", action="store_true",
        help="市场默认清单：多方向词合并去重后按安装量排序（只读联网查询）",
    )
    parser.add_argument(
        "--market-owner", type=str, default=None, metavar="OWNER",
        help="配合 --market search：只查该 GitHub 组织/作者下的技能"
             "（透传 npx skills find --owner，是当前最接近分类浏览的过滤）",
    )
    parser.add_argument(
        "--market-install", type=str, default=None, metavar="PKG_OR_URL",
        help="从技能市场安装（写操作，需 --yes）：包名 owner/repo@skill，"
             "或 GitHub 地址 https://github.com/owner/repo",
    )
    parser.add_argument(
        "--market-skills", type=str, default=None, metavar="NAMES",
        help="配合 --market-install 的 GitHub 地址：指定要装的技能名，"
             "逗号分隔；用 * 表示全部",
    )
    parser.add_argument(
        "--market-agents", type=str, default=None, metavar="AGENTS",
        help="配合 --market-install：指定要启用的客户端，逗号分隔",
    )
    parser.add_argument(
        "--market-preview", type=str, default=None, metavar="URL",
        help="预览 GitHub 仓库里有哪些技能（只读，npx skills add -l）",
    )
    parser.add_argument(
        "--uninstall-skill", type=str, default=None, metavar="NAME",
        help="真卸载技能：调 npx skills remove（撤链接 + 删目录）。"
             "与 --delete-skill 的软删除（移入 _trash 可找回）不同；配 --dry-run 只看计划",
    )
    parser.add_argument(
        "--skill-provenance", action="store_true",
        help="只读：按来源仓库分组列出已安装技能（读 npx skills 的 lock）",
    )
    parser.add_argument(
        "--market-upgrade", type=str, default=None, metavar="NAME",
        help="升级已装技能（写操作，需 --yes）：可按逗号分隔多个技能名",
    )
    parser.add_argument(
        "--yes", action="store_true",
        help="配合 --market-install/--market-upgrade/--skill-rollback：确认执行写操作",
    )
    # === 技能回滚（v0.31.0 #4 后半）===
    parser.add_argument(
        "--list-skill-backups", type=str, default=None, metavar="NAME",
        help="列出某技能的升级前备份（只读）",
    )
    parser.add_argument(
        "--skill-rollback", type=str, default=None, metavar="NAME",
        help="把技能回滚到最近一次升级前的备份（写操作，需 --yes）",
    )
    parser.add_argument(
        "--rollback-to", type=str, default=None, metavar="PATH",
        help="配合 --skill-rollback：指定备份路径（默认取最近一次）",
    )
    parser.add_argument(
        "--prune-skill-backups", action="store_true",
        help="清理升级前备份：内容去重 + 每技能保留最近 N 份（写操作，支持 --dry-run）",
    )
    parser.add_argument(
        "--skill-backup-stats", action="store_true",
        help="只读：升级备份总量（技能数 / 份数 / 占用 / 可清理的重复份数）",
    )
    # === WebDAV 远程同步（v0.31.1，#3 后半）===
    parser.add_argument(
        "--set-webdav-url", type=str, default=None, metavar="URL",
        help="设置 WebDAV 远端根 URL（写 data/webdav_config.yaml，空串=清除）",
    )
    parser.add_argument(
        "--set-webdav-credential", type=str, default=None, metavar="USER:PASS",
        help="设置 WebDAV 凭据（写 data/webdav_credential，0600；空串=清除）",
    )
    parser.add_argument(
        "--webdav-status", action="store_true",
        help="查看 WebDAV 同步状态（只读，凭据脱敏）",
    )
    parser.add_argument(
        "--sync-webdav-push", action="store_true",
        help="本地个人配置推送到远端（写操作，需 --yes；上传前备份远端旧值）",
    )
    parser.add_argument(
        "--sync-webdav-pull", action="store_true",
        help="从远端拉取个人配置到本地（写操作，需 --yes；覆盖前备份本地旧值）",
    )
    # === 技能使用统计（FEAT-10，只读、零侵入）===
    parser.add_argument(
        "--skill-usage", action="store_true",
        help="统计各技能的真实使用情况（读 Codex 会话日志）：加载/浏览/编辑 + 最近使用时间",
    )
    parser.add_argument(
        "--usage-since", type=str, default=None, metavar="ISO_DATE",
        help="配合 --skill-usage：只统计该日期之后的动作（如 2026-08-24）",
    )
    parser.add_argument(
        "--skill-insight", action="store_true",
        help="一次扫描同时产出使用统计与整理建议（两者共用会话日志汇总，避免重扫）",
    )
    parser.add_argument(
        "--dsh-plugins", action="store_true",
        help="列出 DSH（DeepSeek Harness）各 profile 的插件与启用状态（只读；patch 层 config 值不输出）",
    )
    parser.add_argument(
        "--click-log", type=str, default=None, metavar="JSON",
        help="追加交互埋点（JSON 数组）。仅供 GUI 内部调用，正常使用无需手写",
    )
    parser.add_argument(
        "--click-log-summary", action="store_true",
        help="汇总交互埋点（计数 + 最常点击的动作），只读",
    )
    parser.add_argument(
        "--list-languages", action="store_true",
        help="列出可用界面语言（内置 + data/locales/ 下的自定义语言包）",
    )
    parser.add_argument(
        "--locale-bundle", type=str, default=None, metavar="CODE",
        help="输出某语言的完整字典（已与基准语言合并，缺键已回退）",
    )
    parser.add_argument(
        "--locale-template", type=str, default=None, metavar="CODE",
        help="导出可翻译的 JSON 模板（含 _help 说明），用于自制第三方语言包",
    )
    parser.add_argument(
        "--locale-import", type=str, default=None, metavar="PATH",
        help="导入第三方语言包 JSON 到 data/locales/（配 --locale-code 指定语言代码）",
    )
    parser.add_argument(
        "--locale-code", type=str, default=None, metavar="CODE",
        help="配合 --locale-import：目标语言代码（如 ja / fr / de）",
    )
    parser.add_argument(
        "--overwrite", action="store_true",
        help="配合 --locale-import：允许覆盖已存在的同名语言包",
    )
    parser.add_argument(
        "--set-language", type=str, default=None, metavar="CODE",
        help="设置界面语言（写 config.yaml 的 settings.language，带备份）",
    )
    parser.add_argument(
        "--mcp-market", choices=["featured", "search"], default=None,
        help="MCP 服务市场（只读）：featured=首屏清单 search=搜 registry"
             "（需 --market-query）",
    )
    parser.add_argument(
        "--mcp-market-install", type=str, default=None, metavar="REGISTRY_NAME",
        help="把 registry 里的一个 MCP 服务写成端点库条目（配 --dry-run 只看计划）",
    )
    parser.add_argument(
        "--dsh-market", choices=["featured", "categories", "search"],
        default=None,
        help="DSH 插件市场（只读）：featured=按 star 排行 categories=分类统计 "
             "search=按关键词过滤（需 --market-query）",
    )
    parser.add_argument(
        "--dsh-plugin-install", type=str, default=None, metavar="NAME",
        help="把 npm 包装进指定 DSH profile 并追加到启用清单（需 --dsh-profile；配 --dry-run 只看计划）",
    )
    parser.add_argument(
        # ---- AI 接入（2026-12-06）----
        # 设置页的「接入 AI」配置 + 两个 AI 功能（推荐 / 整理）。
        # CSP 是 connect-src 'none'，前端发不出请求，所以全部走后端。
        "--ai-status", action="store_true",
        help="查看 AI 接入配置现状（密钥脱敏只留尾 4 位）",
    )
    parser.add_argument(
        "--ai-set", type=str, default=None, metavar="JSON",
        help="写入 AI 配置。JSON 形如 {\"enabled\":true,\"base_url\":\"...\","
             "\"api_key\":\"...\",\"model\":\"...\"}；也接受分项参数",
    )
    parser.add_argument(
        "--ai-base-url", type=str, default=None, metavar="URL",
        help="配合 --ai-set：OpenAI 兼容端点，如 https://api.deepseek.com/v1",
    )
    parser.add_argument(
        "--ai-api-key", type=str, default=None, metavar="KEY",
        help="配合 --ai-set：API key（只落本机 data/ai_config.json，0600）",
    )
    parser.add_argument(
        "--ai-model", type=str, default=None, metavar="NAME",
        help="配合 --ai-set：模型名，如 deepseek-chat / gpt-4o-mini",
    )
    parser.add_argument(
        "--ai-enable", action="store_true",
        help="配合 --ai-set：启用 AI",
    )
    parser.add_argument(
        "--ai-disable", action="store_true",
        help="配合 --ai-set：停用 AI（保留配置）",
    )
    parser.add_argument(
        "--ai-models", action="store_true",
        help="拉取端点支持的模型列表（GET /models），供设置页做下拉选择",
    )
    parser.add_argument(
        "--ai-test", action="store_true",
        help="AI 连通性自检：发一条最小请求验证 key 与端点",
    )
    parser.add_argument(
        "--ai-advise", action="store_true",
        help="AI 推荐：基于本机现状 + 在线市场，给出该装什么（AI 未配置时用规则版）",
    )
    parser.add_argument(
        "--ai-organize", action="store_true",
        help="AI 整理：分析现有 skill / MCP / 插件的冗余与过时",
    )
    parser.add_argument(
        "--ai-feedback", type=str, default=None, metavar="TEXT",
        help="把用户对建议的反馈抽成结构化偏好并保存（之后的分析会遵守）",
    )
    parser.add_argument(
        "--ai-vote", type=str, default=None, choices=["up", "down"],
        help="记录一条对 AI 建议的赞/踩（弱信号，供后续分析参考）",
    )
    parser.add_argument(
        "--ai-inv-json", type=str, default=None, metavar="JSON",
        help="配合 --ai-feedback：附带当前现状摘要，让 AI 能引用真实数据回答",
    )
    parser.add_argument(
        "--ai-prefs", action="store_true",
        help="查看已记录的偏好（否决 / 要求 / 对话历史）",
    )
    parser.add_argument(
        "--ai-turn-extra", nargs=2, default=None, metavar=("KEY", "JSON"),
        help="给最后一条 assistant 补结构化字段（tools/pending/error/advice/organize）",
    )
    parser.add_argument(
        "--ai-confirm-tool", type=str, default=None, metavar="JSON",
        help="配合 --ai-feedback：用户已确认的工具调用 {tool,args}，传即真执行",
    )
    parser.add_argument(
        "--ai-tools", action="store_true",
        help="配合 --ai-feedback：允许模型调用 CLI 工具（会真的动手）",
    )
    parser.add_argument(
        "--ai-stream-file", type=str, default=None, metavar="PATH",
        help="配合 --ai-feedback/--ai-advise/--ai-organize：把流式增量写成 NDJSON，供前端实时读取",
    )
    parser.add_argument(
        "--ai-images", type=str, default=None, metavar="JSON",
        help="配合 --ai-feedback：附带图片 dataURL 数组，让模型真的看图",
    )
    parser.add_argument(
        "--ai-history-clear", action="store_true",
        help="只清空 AI 对话历史，保留约束（exclude/include/notes）",
    )
    parser.add_argument(
        "--ai-prefs-reset", action="store_true",
        help="清空全部偏好与对话历史",
    )
    parser.add_argument(
        "--ai-inventory", action="store_true",
        help="只采集本机现状（不调用 AI），用于排查或给推荐做预热",
    )
    parser.add_argument(
        "--diagnose", action="store_true",
        help="诊断当前环境与配置：分层检查环境 / 资源 / 配置 / 业务 / AI，"
             "给出结论与首修项。不消耗 AI token，不修改任何文件",
    )
    parser.add_argument(
        "--ai-model-spec", action="store_true",
        help="查看当前模型的容量规格（上下文 / 最大输出）。"
             "规格来源：内置厂商表 → 缓存 → 模型名推断 → 探测；"
             "换到表里没有的新模型时用 --ai-probe-model 探测",
    )
    parser.add_argument(
        "--ai-spec-for", type=str, default=None, metavar="MODEL",
        help="配合 --ai-model-spec：查询**指定模型**（不必先保存为当前模型）。"
             "设置页切换模型时用它即时预览容量，不影响已保存配置",
    )
    parser.add_argument(
        "--ai-probe-model", action="store_true",
        help="主动探测当前模型的上下文上限（会消耗 token，需显式触发）。"
             "递增大输入找到可用上限，结果写入 data/model_specs_cache.json",
    )
    parser.add_argument(
        "--dsh-profile-delete", type=str, default=None, metavar="NAME",
        help="删除一个 DSH profile（**先备份再删**）。必须配 --confirm-name 二次确认；"
             "默认只允许删空 profile（无插件），非空的请先卸载插件",
    )
    parser.add_argument(
        "--dsh-profile-delete-preview", type=str, default=None, metavar="NAME",
        help="检查某个 profile 能否删除（只读）：插件数 / 大小 / 不可删的原因",
    )
    parser.add_argument(
        "--confirm-name", type=str, default=None, metavar="NAME",
        help="配合 --dsh-profile-delete：二次确认，必须与要删的名字完全一致",
    )
    parser.add_argument(
        "--dsh-plugin-uninstall", type=str, default=None, metavar="NAME",
        help="从指定 DSH profile 卸载插件（需 --dsh-profile；内置 bundle 一律拒绝）",
    )
    parser.add_argument(
        "--dsh-profile", type=str, default=None, metavar="NAME",
        help="配合 --dsh-plugin-install / --dsh-plugin-uninstall：目标 profile 名（如 desktop）",
    )
    parser.add_argument(
        "--dsh-home", type=str, default=None, metavar="PATH",
        help="配合 --dsh-plugins：指定 DSH 配置根目录（默认 ~/.dsh）",
    )
    parser.add_argument(
        "--progress-file", type=str, default=None, metavar="PATH",
        help="配合 --skill-usage/--merge-advice：把扫描进度原子写入该文件（GUI 轮询用，只写进度不写结论）",
    )
    # === 技能整理建议（FEAT-11，只读，不删不改不移）===
    parser.add_argument(
        "--merge-advice", action="store_true",
        help="产出技能整理建议（只读）：可执行合并组 / 上游仅标注 / 已否决变体，不删改任何文件",
    )
    parser.add_argument(
        "--client-command", type=str, default=None,
        help="配合 --add-client：安装检测用的 CLI 命令（如 foo）",
    )
    parser.add_argument(
        "--client-config-paths", type=str, default=None,
        help="配合 --add-client：安装检测用的配置文件路径，逗号分隔（如 ~/.foo/mcp.json,~/.foo/settings.json）",
    )
    parser.add_argument(
        "--update-client", type=str, default=None, metavar="NAME",
        help="更新已注册客户端的安装证据/目录设置（配合 --app-bundles/--commands/--config-paths/--skills-path/--mcp-config-path/--scan-dir；写操作，支持 --dry-run）",
    )
    parser.add_argument(
        "--app-bundles", type=str, default=None,
        help="配合 --update-client：安装检测用 App Bundle 路径，逗号分隔",
    )
    parser.add_argument(
        "--commands", type=str, default=None,
        help="配合 --update-client：安装检测用 CLI 命令，逗号分隔",
    )
    parser.add_argument(
        "--config-paths", type=str, default=None,
        help="配合 --update-client：安装检测用配置文件路径，逗号分隔",
    )
    parser.add_argument(
        "--skills-path", type=str, default=None,
        help="配合 --update-client：客户端 skills 目录路径",
    )
    parser.add_argument(
        "--mcp-config-path", type=str, default=None,
        help="配合 --update-client：客户端 MCP 配置文件路径",
    )
    parser.add_argument(
        "--scan-dir", type=str, default=None,
        help="配合 --update-client：客户端默认扫描目录",
    )
    parser.add_argument(
        "--add-defaults", action="store_true",
        help="一键「默认添加」所有主流 IDE/Agent 到 discovered 持久化（写操作，支持 --dry-run）",
    )
    parser.add_argument(
        "--remove-client", type=str, default=None, metavar="NAME",
        help="移除客户端：本机停用 + discovered 条目 + 残留配置 + skills 链接（不删 trunk 共享注册表；写操作，支持 --dry-run）",
    )
    parser.add_argument(
        "--cleanup-config", action="store_true",
        help="清理 config_only（仅有配置、无 app/cli）客户端的残留配置文件（配合 --client 定向清理单个客户端；写操作，支持 --dry-run）",
    )
    parser.add_argument(
        "--set-unified-dir", type=str, default=None, metavar="PATH",
        help="写入 config.yaml 的 unified_skills_dir（写操作，支持 --dry-run）",
    )
    # === 阶段五（通用管理台）：skill 级文件操作（备份 / 导出 / 重命名 / 软删除） ===
    parser.add_argument(
        "--backup-skill", type=str, default=None, metavar="SKILL",
        help="备份指定 skill 目录到统一目录 _backup/（写操作，支持 --dry-run）",
    )
    parser.add_argument(
        "--export-skill", type=str, default=None, metavar="SKILL",
        help="导出指定 skill 目录为 zip（写操作，支持 --dry-run）",
    )
    parser.add_argument(
        "--rename-skill", type=str, default=None, metavar="SKILL",
        help="编辑指定 skill 的 SKILL.md 显示名/描述（配合 --new-name/--new-description；写操作，支持 --dry-run）",
    )
    parser.add_argument(
        "--new-name", type=str, default=None, metavar="NAME",
        help="配合 --rename-skill：新显示名",
    )
    parser.add_argument(
        "--new-description", type=str, default=None, metavar="DESC",
        help="配合 --rename-skill：新描述",
    )
    parser.add_argument(
        "--delete-skill", type=str, default=None, metavar="SKILL",
        help="软删除指定 skill：先备份再移入统一目录 _trash/（写操作，支持 --dry-run）",
    )
    parser.add_argument(
        "--set-tool-path", nargs=3, metavar=("TOOL", "FIELD", "VALUE"),
        help="覆盖某个内置 Agent 的默认路径（写 data/local_overrides.yaml）；"
             "FIELD 可取 app_bundles / commands / config_paths / skills_path / "
             "mcp_config_path / rules_paths",
    )
    parser.add_argument(
        "--reset-tool-path", nargs="+", metavar="TOOL",
        help="清除路径覆盖：`--reset-tool-path TOOL FIELD` 只清该字段，"
             "`--reset-tool-path TOOL` 清整个工具",
    )
    parser.add_argument(
        "--shared-rules-audit", action="store_true",
        help="只读检查：每个 Agent 的约束文件里是否都有当前共享约束块，"
             "以及内容是否与配置一致（不写任何文件）",
    )
    parser.add_argument(
        "--shared-rules-get", action="store_true",
        help="读取当前共享约束内容（配合 --format json）",
    )
    parser.add_argument(
        "--shared-rules-set", type=str, default=None, metavar="TEXT",
        help="保存共享约束内容（空串 = 清空，等于停用）",
    )
    parser.add_argument(
        "--shared-rules-toggle", nargs=2, metavar=("CLIENT", "on|off"),
        help="开 / 关某个 Agent 的共享约束参与开关（关掉的 Agent 不参与检查与同步）",
    )
    parser.add_argument(
        "--shared-rules-apply", nargs="*", default=None, metavar="CLIENT",
        help="把共享约束块同步进指定客户端（不指定 = 所有已配置的客户端）；"
             "只替换/插入标记块，块外内容逐字节不动；写前自动备份",
    )
    parser.add_argument(
        "--list-tool-paths", action="store_true",
        help="列出当前的路径覆盖（内置注册表之上叠加的那层）",
    )
    parser.add_argument(
        "--prune-skill-lock", action="store_true",
        help="清理来源登记表里「统一库已无目录」的残留登记（写操作，支持 --dry-run；"
             "只删磁盘上确实不存在的条目，改前自动备份登记表）",
    )
    parser.add_argument(
        "--merge-skills", action="store_true",
        help="按整理建议执行合并（FEAT-12，写操作）：把 --merge-fold 的技能备份后"
             "移入 _trash/，保留 --merge-keep 不动；执行前会重算判据确认建议仍成立",
    )
    parser.add_argument(
        "--merge-keep", type=str, default=None, metavar="SKILL",
        help="配合 --merge-skills：保留的技能（不被改动）",
    )
    parser.add_argument(
        "--merge-fold", type=str, default=None, metavar="A,B",
        help="配合 --merge-skills：要归并的技能，逗号分隔；传 all 表示全部可执行组",
    )

    # === Git 技能源（2026-11-07）：把「一个 Git 目录」作为技能来源登记与同步 ===
    parser.add_argument(
        "--list-git-sources", action="store_true",
        help="只读：列出已登记的 Git 技能源及其状态（分支 / 提交 / 领先落后 / 技能数）",
    )
    parser.add_argument(
        "--add-git-source", type=str, default=None, metavar="PATH",
        help="把已存在的 Git 目录登记为技能源（不 clone；配合 --git-source-id/--git-source-label）",
    )
    parser.add_argument(
        "--adopt-git-source", action="store_true",
        help="自动把当前统一技能目录登记为主源（只在从未登记过任何 Git 源时生效；"
             "统一目录不是 git 工作区则如实拒绝；支持 --dry-run）",
    )
    parser.add_argument(
        "--remove-git-source", type=str, default=None, metavar="ID",
        help="从登记表移除 Git 源（只移除登记，磁盘目录保留）",
    )
    parser.add_argument(
        "--git-source-id", type=str, default=None, metavar="ID",
        help="配合 --add-git-source：自定义源 id（默认取目录名）",
    )
    parser.add_argument(
        "--git-source-label", type=str, default=None, metavar="LABEL",
        help="配合 --add-git-source：展示用名称",
    )
    parser.add_argument(
        "--clone-git-source", type=str, default=None, metavar="URL",
        help="从远端 clone 一个技能源到 --git-source-target（写操作，支持 --dry-run）",
    )
    parser.add_argument(
        "--git-source-target", type=str, default=None, metavar="PATH",
        help="配合 --clone-git-source：clone 目标目录",
    )
    parser.add_argument(
        "--git-branch", type=str, default=None, metavar="BRANCH",
        help="配合 --clone-git-source：指定分支",
    )
    parser.add_argument(
        "--set-primary-git-source", type=str, default=None, metavar="ID",
        help="把某 Git 源设为统一技能目录（同一时刻只有一个；等价于 --set-unified-dir 的新入口）",
    )
    parser.add_argument(
        "--check-git-sources", action="store_true",
        help="只读：fetch 后报告各 Git 源的领先/落后情况（不改变工作区）",
    )
    parser.add_argument(
        "--pull-git-sources", action="store_true",
        help="拉取各 Git 源（默认仅快进；分叉或脏工作区拒绝；支持 --dry-run）",
    )
    parser.add_argument(
        "--commit-git-sources", action="store_true",
        help="把各 Git 源的本地改动提交为一个 commit（先看清单再确认；支持 --dry-run）",
    )
    parser.add_argument(
        "--git-commit-message", type=str, default=None, metavar="MSG",
        help="配合 --commit-git-sources：提交信息（默认自动生成）",
    )
    parser.add_argument(
        "--push-git-sources", action="store_true",
        help="推送各 Git 源的本地提交到远端（支持 --dry-run）",
    )
    parser.add_argument(
        "--git-merge", action="store_true",
        help="配合 --pull-git-sources：允许合并（默认仅 fast-forward，分叉即拒绝）",
    )
    parser.add_argument(
        "--git-discover", type=str, default=None, metavar="PATH",
        help="只读：递归发现某个目录下的技能（顶层计入数量，嵌套单独列出）",
    )

    return parser
