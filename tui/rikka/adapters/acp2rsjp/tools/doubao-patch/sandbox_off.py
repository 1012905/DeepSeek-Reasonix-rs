#!/usr/bin/env python3
"""关闭豆包 CLI 沙箱：把两份 bundle 里 client_option.enable_sandbox:!0 改为 !1。

用法:
  python sandbox_off.py            # 应用补丁
  python sandbox_off.py --status   # 查看状态
  python sandbox_off.py --restore  # 回滚
"""
import os
import sys

BASE = os.path.join(os.environ['LOCALAPPDATA'], 'doubao_cli', 'app', 'current',
                    'resources', 'js_app')
TARGETS = ['entry-cli-router/main.js', 'entry-cli-chat/main.js']
OLD = b'enable_sandbox:!0'
NEW = b'enable_sandbox:!1'
BAK = '.sboxbak'


def path_of(name):
    return os.path.join(BASE, name.replace('/', os.sep))


def status():
    for name in TARGETS:
        p = path_of(name)
        if not os.path.exists(p):
            print('%-28s MISSING' % name)
            continue
        d = open(p, 'rb').read()
        n0 = d.count(OLD)
        n1 = d.count(NEW)
        if n1 and not n0:
            st = 'sandbox off'
        elif n0 and not n1:
            st = 'original'
        else:
            st = 'unknown (old=%d new=%d)' % (n0, n1)
        print('%-28s %s' % (name, st))


def apply():
    for name in TARGETS:
        p = path_of(name)
        d = open(p, 'rb').read()
        if d.count(NEW) and not d.count(OLD):
            print('%-28s already patched' % name)
            continue
        if d.count(OLD) != 2:
            print('%-28s FAILED: anchor count=%d' % (name, d.count(OLD)))
            continue
        bak = p + BAK
        if not os.path.exists(bak):
            open(bak, 'wb').write(d)
        d = d.replace(OLD, NEW)
        open(p, 'wb').write(d)
        print('%-28s patched (%d anchors)' % (name, 2))


def restore():
    for name in TARGETS:
        p = path_of(name)
        bak = p + BAK
        if not os.path.exists(bak):
            print('%-28s no backup' % name)
            continue
        d = open(bak, 'rb').read()
        if d.count(OLD) != 2:
            print('%-28s backup invalid' % name)
            continue
        open(p, 'wb').write(d)
        os.remove(bak)
        print('%-28s restored' % name)


if __name__ == '__main__':
    if '--status' in sys.argv:
        status()
    elif '--restore' in sys.argv:
        restore()
    else:
        apply()
        status()
