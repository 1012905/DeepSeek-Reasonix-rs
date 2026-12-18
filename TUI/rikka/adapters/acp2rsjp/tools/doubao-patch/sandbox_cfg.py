#!/usr/bin/env python3
"""关闭 doubao.exe 内嵌默认云配置里的 inherit_user 沙箱开关。

saman_sandbox_switch_config:
  enable_allow_all_inherit_user_sandbox: true -> false
  enable_inherit_user_sandbox:          true -> false

等长替换（': true' 6 字节 -> ':false' 6 字节），不改文件大小。
用法:
  python sandbox_cfg.py            # 应用
  python sandbox_cfg.py --status   # 查看状态
  python sandbox_cfg.py --restore  # 回滚
"""
import os
import sys

EXE = os.path.join(os.environ['LOCALAPPDATA'], 'doubao_cli', 'app', 'current', 'doubao.exe')
BAK = EXE + '.sboxcfg.bak'

OLD = [
    b'"enable_allow_all_inherit_user_sandbox": true',
    b'"enable_inherit_user_sandbox": true',
]
NEW = [
    b'"enable_allow_all_inherit_user_sandbox":false',
    b'"enable_inherit_user_sandbox":false',
]


def status():
    if not os.path.exists(EXE):
        print('doubao.exe missing')
        return
    d = open(EXE, 'rb').read()
    print('size      :', len(d))
    for o, n in zip(OLD, NEW):
        print('  old=%-2d new=%-2d  %s' % (d.count(o), d.count(n), o.decode()))
    print('backup    :', os.path.exists(BAK), os.path.getsize(BAK) if os.path.exists(BAK) else '')


def apply():
    d = open(EXE, 'rb').read()
    if all(d.count(n) == 1 for n in NEW) and all(d.count(o) == 0 for o in OLD):
        print('already patched')
        return
    for o, n in zip(OLD, NEW):
        if d.count(o) != 1:
            print('FAILED: anchor count %d for %s' % (d.count(o), o.decode()))
            return
    if not os.path.exists(BAK):
        open(BAK, 'wb').write(d)
    for o, n in zip(OLD, NEW):
        d = d.replace(o, n)
    open(EXE, 'wb').write(d)
    print('patched: %d anchors, size %d' % (len(OLD), len(d)))


def restore():
    if not os.path.exists(BAK):
        print('no backup')
        return
    d = open(BAK, 'rb').read()
    open(EXE, 'wb').write(d)
    os.remove(BAK)
    print('restored, size %d' % len(d))


if __name__ == '__main__':
    if '--status' in sys.argv:
        status()
    elif '--restore' in sys.argv:
        restore()
    else:
        apply()
        status()
