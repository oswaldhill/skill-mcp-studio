"""键盘可达性护栏（评审 P1：`tabindex="0"` 必须有键盘触发路径）。

## 为什么需要它

`tabindex="0"` + `role="button"` 只让元素**能被 Tab 聚焦**，不会自动让它
**能被 Enter/Space 激活** —— 后者必须显式实现。二者缺一时，界面上表现为
「光标停在那儿，按什么都没反应」，而鼠标用户完全察觉不到。

实测曾有一处正是这样：`.tag-upgradable`（技能可升级标签）声明了
`role="button" tabindex="0"`，视觉上还有 `cursor: pointer` 与 `:focus-visible`
轮廓，但**只绑了 click**，键盘用户无法升级。

## 断言口径

非原生 `<button>`、却声明 `role="button"` + `tabindex="0"` 的元素，必须在
源码里存在对应的键盘处理。判定用「该 class 名是否出现在某个 keydown 处理器
的作用范围内」——宁可宽松也不误伤：它防的是「完全忘了加键盘路径」，
不是精确的调用图分析。
"""

import re
import unittest
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
DASHBOARD = ROOT / "gui" / "dashboard.html"


def _src() -> str:
    return DASHBOARD.read_text(encoding="utf-8")


def _keydown_handlers(src: str):
    """返回所有 keydown 监听器的文本片段 —— 用**括号配对**精确切出。

    早先试过「切到下一个行首 `});`」，但项目里有嵌套 forEach 的监听器
    （`body.querySelectorAll(...).forEach(... addEventListener("keydown", ...)`），
    粗切会把后续无关代码一并吞进来，导致「某 class 名命中」的假阳性。
    """
    out = []
    for m in re.finditer(r'addEventListener\(\s*"keydown"', src):
        # 配对起点是 `addEventListener` 后面那个 `(` —— 用匹配起点向后找，
        # 不能用 m.end()-1（那落在 `"keydown"` 的引号里，配对会瞬间闭合）。
        i = src.index("(", m.start())
        depth = 0
        j = i
        while j < len(src):
            ch = src[j]
            if ch == "(":
                depth += 1
            elif ch == ")":
                depth -= 1
                if depth == 0:
                    break
            j += 1
        out.append(src[m.start():j + 1])
    return out


class KeyboardReachabilityTest(unittest.TestCase):
    def test_every_synthetic_button_is_covered_by_a_keydown_handler(self):
        """非原生 button 的可聚焦元素，必须落在某个 keydown 处理器的作用范围内。"""
        src = _src()
        handlers = _keydown_handlers(src)
        self.assertGreater(len(handlers), 0, "源码里找不到任何 keydown 监听器")

        candidates = []
        for m in re.finditer(r"<([a-z]+)([^>]*\brole=\"button\"[^>]*)>", src):
            tag, attrs = m.group(1), m.group(2)
            if tag == "button" or 'tabindex="0"' not in attrs:
                continue
            cls = re.search(r'class="([^"]*)"', attrs)
            classes = cls.group(1).split() if cls and cls.group(1) else []
            # 用「最具辨识度」的类名做核对：`tag` 这类通用类会误判成其它标签，
            # 优先取更具体的那个（如 tag-upgradable 而非首个 tag）。
            distinctive = sorted(classes, key=len, reverse=True)
            # 同时收集该元素的 data-* 属性名：绑定常按属性选择器写
            # （如 `[data-skill-upgrade]`），只认类名会误判成「没有键盘路径」。
            datas = re.findall(r'(data-[a-z-]+)=', attrs)
            candidates.append((tag, distinctive[0] if distinctive else "", datas))

        self.assertGreater(len(candidates), 0,
                           "未找到 role=button + tabindex=0 的非原生元素，抽取正则可能失效")

        for tag, cls, datas in candidates:
            with self.subTest(tag=tag, cls=cls):
                self.assertTrue(
                    cls or datas,
                    f"<{tag}> 既无 class 也无 data-* 属性，无法核对键盘路径",
                )
                # 类名 或 该元素的任一 data-* 属性 命中 keydown 处理器即可
                probes = [cls] + list(datas)
                covered = any(p in h for h in handlers for p in probes)
                self.assertTrue(
                    covered,
                    f"<{tag} class={cls}> 声明了 role=button + tabindex=0，"
                    f"但类名与 data 属性 {datas} 都没出现在任何 keydown 处理器里 —— "
                    "键盘用户无法激活。要么补 keydown，要么改成原生 <button>。",
                )

    def test_skill_upgrade_keyboard_reuses_click(self):
        """升级标签的键盘路径必须派发 click，不得另写一套动作逻辑。

        双份逻辑会漂移（项目里多个缺陷源于此）。这里锁住「键盘 -> click」形态。
        """
        src = _src()
        # 只取提到 data-skill-upgrade 的那个 keydown 处理器
        target = [h for h in _keydown_handlers(src) if "data-skill-upgrade" in h]
        self.assertEqual(1, len(target),
                         f"应有且仅有 1 个 keydown 处理器提到 data-skill-upgrade，"
                         f"实际 {len(target)} 个")
        self.assertIn(".click()", target[0],
                      "键盘路径应派发 click 复用既有动作，而不是重写一份")

    def test_hint_q_shows_tooltip_on_keyboard_focus(self):
        """`hint-q` 是纯展示元素（不触发动作），但必须在键盘聚焦时显示提示。

        它靠 CSS `:focus-visible::after` 实现，无需 keydown —— 本用例把这个
        「不需要 keydown」的判断显式化，避免后人误加无意义的处理器。
        """
        src = _src()
        self.assertIn(".hint-q:focus-visible::after", src,
                      "hint-q 缺少键盘聚焦时的提示气泡样式，键盘用户看不到说明")


if __name__ == "__main__":
    unittest.main()
