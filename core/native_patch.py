"""Version-pinned adaptation of a released native DSH plugin, not a bridge/build.

每个受支持版本在 ``SUPPORTED_BASELINES`` 里有一条显式记录：入口 SHA-256、
入口字节数、锚点出现次数。**未知版本一律拒绝**，不做"任意版本都放行"的
通配匹配 —— 原生插件是宿主内部实现，跨版本内部结构会变，放行未验证的
版本等于把未审查的代码路径写进用户配置。

2026-11-22 新增 0.2.2-rc.5。实测结论：

* 入口从 36,113 字节增长到 59,920 字节（+23,807），SHA 完全改变；
* 但 clientInfo 的注入点形态未变：仍是
  ``new Client({ name: "dsh-mcp-client", version: "0.0.1" }, ...)``，
  锚点 ``name: "dsh-mcp-client",`` 恰好出现 1 次；
* 依赖从若干内部包扩展到 11 个 import 说明符（去重后 9 个外部包），
  逐个解析 ``package.json`` 的 exports 全部命中原 App 内文件。

因此 rc.1 的替换策略可原样复用，但**必须按版本分别校验入口 SHA**，
不能只改版本号字符串。
"""
import hashlib
import json
import re
import struct
from pathlib import Path

ENTRY = 'dsh/node_modules/@deepseek-ai/dsh-mcp-client/lib/index.js'

# 支持的原生插件基线：exact version -> 入口事实。
# 新增版本前必须先实测入口 SHA、字节数与锚点次数，并跑通依赖解析；
# 只改这里的版本号而不核对 SHA 会导致 unsupported_native_plugin_baseline。
SUPPORTED_BASELINES = {
    '0.2.2-rc.1': {
        'entry_sha256': '64dfc9127a47d9d453d72022b47d3b8d8a5c82cad756ac1114b09faf1a956120',
        'entry_size': 36113,
        'anchor': 'name: "dsh-mcp-client",',
        'anchor_count': 1,
    },
    '0.2.2-rc.5': {
        'entry_sha256': '879b2364e28563626697dd5e3dcf64dcae61dd215dc8f21b283cb7616a672bde',
        'entry_size': 59920,
        'anchor': 'name: "dsh-mcp-client",',
        'anchor_count': 1,
    },
}

# 向后兼容：rc.1 基线是该模块最早支持的版本，保留常量供既有调用方与测试引用。
UPSTREAM_SHA256 = SUPPORTED_BASELINES['0.2.2-rc.1']['entry_sha256']


def supported_versions():
    """受支持的原生插件版本（升序由调用方决定）。"""
    return tuple(SUPPORTED_BASELINES)


def is_supported_version(version):
    return version in SUPPORTED_BASELINES


def _archive_reader(archive):
    """打开 archive 并返回一个读取器，供调用方在其生命周期内多次读取。

    调用方负责关闭：用返回的 ``(stream, read)``，或在 with 块内自行管理。
    """
    stream = archive.open('rb')
    try:
        raw_header = stream.read(16)
        if len(raw_header) != 16:
            # 损坏/截断的 asar：统一成 ValueError，让调用方能按
            # unsupported_native_plugin_baseline 处理，而不是漏出 struct.error。
            raise ValueError('native_archive_header_limit')
        header = struct.unpack('<IIII', raw_header)
        if header[3] > 32 * 1024 * 1024:
            raise ValueError('native_archive_header_limit')
        tree = json.loads(stream.read(header[3]))
    except struct.error:
        stream.close()
        raise ValueError('native_archive_header_limit') from None
    except Exception:
        stream.close()
        raise

    def read(path):
        node = tree
        for part in path.split('/'):
            node = node['files'][part]
        if node.get('unpacked') or node.get('size', 0) > 2 * 1024 * 1024:
            raise ValueError('unsupported_native_archive_entry')
        stream.seek(8 + header[1] + int(node['offset']))
        return stream.read(node['size'])

    return stream, read


def probe_baseline(app_path):
    """只读探测：返回入口 SHA 与字节数，不假设任何受支持版本。

    ``--native-identity`` 用它判断"这个安装是不是受支持基线"，
    不需要先知道版本号。未知结果由调用方转成 unsupported。
    """
    archive = Path(app_path) / 'Contents/Resources/app.asar'
    stream, read = _archive_reader(archive)
    try:
        entry = read(ENTRY)
    finally:
        stream.close()
    return {'entry_sha256': hashlib.sha256(entry).hexdigest(),
            'entry_size': len(entry)}


def baseline_for(entry_sha256):
    """按入口 SHA 反查受支持基线；返回 ``(version, spec)`` 或 ``(None, None)``。"""
    for version, spec in SUPPORTED_BASELINES.items():
        if spec['entry_sha256'] == entry_sha256:
            return version, spec
    return None, None


def native_patch_spec(app_path, version=None):
    """生成适配副本内容与清单。

    ``version`` 指定走哪条基线；缺省时按入口 SHA 反查。**两条路径都必须
    命中 ``SUPPORTED_BASELINES``**，SHA 不符即抛
    ``unsupported_native_plugin_baseline``。
    """
    archive = Path(app_path) / 'Contents/Resources/app.asar'
    # 依赖解析要多次读取同一 archive，因此必须持有打开的文件句柄直到结束。
    stream, read = _archive_reader(archive)
    try:
        original = read(ENTRY)

        actual_sha = hashlib.sha256(original).hexdigest()
        resolved_version, spec = baseline_for(actual_sha)
        if version is not None and version != resolved_version:
            # 明确的版本声明与实测入口不一致：拒绝，避免用错基线写盘。
            raise ValueError('unsupported_native_plugin_baseline')
        if spec is None:
            raise ValueError('unsupported_native_plugin_baseline')
        if len(original) != spec['entry_size']:
            raise ValueError('unsupported_native_plugin_baseline')

        anchor = spec['anchor'].encode()
        if original.count(anchor) != spec['anchor_count']:
            raise ValueError('unsupported_native_plugin_baseline')

        expected = original.replace(anchor, b'name: "DeepSeek Harness",')
        if expected == original:
            raise ValueError('native_patch_anchor_missing')

        imports = {}
        for spec_name in re.findall(rb'from "([^"]+)"', original):
            spec_name = spec_name.decode()
            if spec_name.startswith('node:'):
                continue
            parts = spec_name.split('/')
            count = 2 if spec_name.startswith('@') else 1
            package = '/'.join(parts[:count])
            subpath = '.' if len(parts) == count else './' + '/'.join(parts[count:])
            info = json.loads(read('dsh/node_modules/' + package + '/package.json'))
            target = info['exports'][subpath]
            while isinstance(target, dict):
                target = target.get('import', target.get('default'))
            if not isinstance(target, str) or '..' in target.split('/'):
                raise ValueError('unsupported_native_peer_export')
            relative = 'dsh/node_modules/' + package + '/' + target.removeprefix('./')
            read(relative)  # Fail before writes if an original peer is missing.
            uri = (archive / relative).as_uri().replace('%40', '@')
            imports[spec_name] = uri
            expected = expected.replace(('from "' + spec_name + '"').encode(),
                                        ('from "' + uri + '"').encode())
    finally:
        stream.close()

    return {'content': expected.decode(), 'manifest': {
        'upstream_package': '@deepseek-ai/dsh-mcp-client', 'version': resolved_version,
        'upstream_entry_sha256': actual_sha,
        'patched_entry_sha256': hashlib.sha256(expected).hexdigest(),
        'original_application_imports': imports, 'app_bundle_modified': False,
        'build_performed': False}}
