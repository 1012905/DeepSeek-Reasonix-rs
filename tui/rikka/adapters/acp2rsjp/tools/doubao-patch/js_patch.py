#!/usr/bin/env python3
"""豆包 CLI 收尾补丁：把 ReplyFinish 提前到 AnswerFinish。

问题：服务端发完正文后，可能延迟 1s ~ 60s 才下发 SSE_REPLY_END end_type=3，
      而客户端只在 end_type=3（stage=FINALLY）时才 finish()，于是界面干等。

修法：在 end_type=2（AnswerFinish，整个答案结束）时，本地合成一次
      ReplyFinish，让 stage 立刻变 FINALLY 并 finish()。

用法：
    python js_patch.py            # 打补丁
    python js_patch.py --status   # 看状态
    python js_patch.py --restore  # 还原

注意：
  * 打补丁前必须退出所有 doubao.exe（含 --type=service），否则常驻服务
    仍在跑内存里的旧代码。
  * 豆包升级会覆盖 resources/js_app，需要重新打。
"""

import os
import shutil
import sys

BASE = os.path.join(
    os.environ.get("LOCALAPPDATA", os.path.expanduser("~")),
    "doubao_cli", "app", "current", "resources", "js_app",
)

# 两份 bundle 内联了同一套 SDK，但压缩后的变量名不同，所以分别给出
# (old, new)。old 必须唯一命中一次。
PATCHES = {
    "entry-cli-chat/main.js": (
        'c===w.FINALLY&&e.finish();return}',
        '(c===w.FINALLY||r===T.ReplyEndType_AnswerFinish)&&'
        '(c!==w.FINALLY&&('
        't.writeSSEReplyEnd(T.ReplyEndType_ReplyFinish,'
        '{msg_finish_attr:s,answer_finish_attr:o},i).forEach(t=>{e.publish(t)}),'
        'e.timeoutCounter.clearHeartbeatTimeoutTimer()),e.finish());return}',
    ),
    "entry-cli-router/main.js": (
        'l===E.m.FINALLY&&e.finish();return}',
        '(l===E.m.FINALLY||i===b.ReplyEndType_AnswerFinish)&&'
        '(l!==E.m.FINALLY&&('
        't.writeSSEReplyEnd(b.ReplyEndType_ReplyFinish,'
        '{msg_finish_attr:r,answer_finish_attr:o},s).forEach(t=>{e.publish(t)}),'
        'e.timeoutCounter.clearHeartbeatTimeoutTimer()),e.finish());return}',
    ),
}


def target(name):
    return os.path.join(BASE, name.replace("/", os.sep))


def state(name, old, new):
    p = target(name)
    if not os.path.exists(p):
        return "missing"
    s = open(p, encoding="utf-8", errors="replace").read()
    if new in s:
        return "patched"
    if old in s:
        return "clean"
    return "unknown(版本不匹配)"


def main():
    restore = "--restore" in sys.argv
    status = "--status" in sys.argv or "--check" in sys.argv

    if status:
        for name, (old, new) in PATCHES.items():
            print("%-28s %s" % (name, state(name, old, new)))
        return 0

    if restore:
        here = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
        for name in PATCHES:
            p, bak = target(name), target(name) + ".bak"
            src = None
            if os.path.exists(bak):
                src = bak
            else:
                # 安装目录的 .bak 可能被升级/修复清掉，退回项目内的独立副本
                alt = os.path.join(here, "backup", "js_orig",
                                   name.replace("/", "_") + ".orig")
                if os.path.exists(alt):
                    src = alt
            if not src:
                print("%-28s no backup" % name)
                continue
            shutil.copy2(src, p)
            if os.path.exists(bak) and src == bak:
                os.remove(bak)
            print("%-28s restored from %s" % (name, os.path.basename(src)))
        return 0

    rc = 0
    for name, (old, new) in PATCHES.items():
        p = target(name)
        if not os.path.exists(p):
            print("%-28s missing" % name)
            rc = 1
            continue
        s = open(p, encoding="utf-8", errors="replace").read()
        if new in s:
            print("%-28s already patched" % name)
            continue
        n = s.count(old)
        if n != 1:
            print("%-28s FAILED: anchor matched %d times" % (name, n))
            rc = 1
            continue
        bak = p + ".bak"
        if not os.path.exists(bak):
            shutil.copy2(p, bak)
        open(p, "w", encoding="utf-8", newline="").write(s.replace(old, new))
        print("%-28s patched (backup: %s)" % (name, os.path.basename(bak)))
    return rc


if __name__ == "__main__":
    sys.exit(main())
