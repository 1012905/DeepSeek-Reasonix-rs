#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""
ws_keepalive.py — 修豆包 CLI 通知 WebSocket 的保活缺陷，并打开观测日志

背景
----
CLI 只有一条常驻云连接：/alice/user/launch -> frontier(pbbp2) WebSocket。
握手参数里带 deviceID，服务端靠它判定"这台设备在不在线"。
同一条连接还负责下发 break_stream_msg_notify（手机端点停止）、
general_interaction_ask_notify（审批交互）、pull_msg_notify（新消息）。
这条连接一断，手机端就显示离线，停止按钮也失效。

SDK 默认保活参数（entry-cli-router/main.js 模块 7079）
    pingInterval        15s   每 15 秒发一次 "hi"
    pingTimeoutInterval 4s    4 秒内没回应算一次丢包
    pingLossCount       2     丢 2 次就重连

两个缺陷
--------
1) 丢包计数在 ping 成功时从不归零
   _onMessage 收到 pong 只做 _clearPingTimer() + emit("ping_once_success")，
   没有 resetCounter()。于是 "连续丢 2 次" 实际是 "整条连接生命周期累计丢 2 次"，
   两次相隔几小时也照样触发断连。进程跑得越久越必然踩到。

2) resetCounter(e=0) 会把 maxLossCount 也设成 0
   _handleReconnect() 调的是 resetCounter()，不带参数 -> maxLossCount=0
   -> checkReachMaxCount() 恒真 -> 之后每一次丢包都立刻重连。
   也就是断过一次之后，这条连接会变得越来越脆。

补丁内容
--------
A. ping 成功时 resetCounter(pingLossCount)      -> 恢复成"连续丢 2 次"
B. _handleReconnect 里 resetCounter(pingLossCount) -> 不再把阈值清零
C. 丢包 / 恢复时写日志（走 console 通道，落到 logs/native/doubao-YYYYMMDD.log）
D. socket SDK 注入的 logger 从 persist 换成 console
   persist 不落盘，console 才落盘；换完之后 ws_connection_session /
   ws_connect_transaction 这些内置追踪事件（含 close_reason、session_uptime_ms）
   也会一起落盘，断连就有据可查。

用法
----
    python ws_keepalive.py            # 打补丁
    python ws_keepalive.py --status   # 查看状态
    python ws_keepalive.py --restore  # 从 .wskbak 还原
"""

import os
import shutil
import sys

JS_APP = os.path.join(
    os.environ.get("LOCALAPPDATA", os.path.expanduser("~")),
    "doubao_cli", "app", "current", "resources", "js_app",
)

MARKER = b"ws_ping_timeout"

# ---------------------------------------------------------------- 通用补丁
A1_OLD = b'this._clearPingTimer(),this.emit("ping_once_success","success")'
A1_NEW = (
    b'this._clearPingTimer(),'
    b'(()=>{try{let n=this._pingLossCounter?.count||0;'
    b'n>0&&this.logger.info({eventName:"ws_ping_recovered",meta:{loss_count:n}})}catch(_){}})(),'
    b'this._pingLossCounter?.resetCounter(this._options.pingLossCount??2),'
    b'this.emit("ping_once_success","success")'
)

A2_OLD = (
    b'_handleReconnect(){this._navigatorOnline()&&!this._readyClosed&&('
    b'this._endpointManager?.resetEndpointConfig(),'
    b'this._pingLossCounter?.resetCounter(),'
    b'this._ws?this._disconnect(1001,"going away, try reconnecting server",!0):this._connect())}'
)
A2_NEW = A2_OLD.replace(
    b'this._pingLossCounter?.resetCounter()',
    b'this._pingLossCounter?.resetCounter(this._options.pingLossCount??2)',
)

A3_OLD = (
    b'_handleReconnectTimeout(){this._pingLossCounter?.addCount(),'
    b'this.emit("ping_once_timeout","timeout"),'
    b'this._pingLossCounter?.checkReachMaxCount()?this._handleReconnect():this._ping()}'
)
A3_NEW = (
    b'_handleReconnectTimeout(){this._pingLossCounter?.addCount();'
    b'try{this.logger.info({eventName:"ws_ping_timeout",meta:{'
    b'loss_count:this._pingLossCounter?.count,'
    b'max_loss:this._pingLossCounter?.maxLossCount,'
    b'ping_interval:this._options.pingInterval,'
    b'ping_timeout:this._options.pingTimeoutInterval,'
    b'ready_state:this._ws?.readyState,'
    b'endpoint:String(this._url||"").split("?")[0]}})}catch(_){}'
    b'this.emit("ping_once_timeout","timeout"),'
    b'this._pingLossCounter?.checkReachMaxCount()?this._handleReconnect():this._ping()}'
)

# ---------------------------------------------------------------- 各文件专属：logger 通道
FACTORY = {
    "entry-cli-router/main.js": (
        b'function tM(e={}){return new tR({info:e=>{let t;return t=e,h.v.persist.info(t)},'
        b'success:e=>{let t;return t=e,h.v.persist.success(t)},'
        b'error:e=>{let t;return t=e,h.v.persist.error(t)}},e)}'
    ),
    "entry-cli-chat/main.js": (
        b'function e9(e={}){return new e8({info:e=>{let t;return t=e,l.v.persist.info(t)},'
        b'success:e=>{let t;return t=e,l.v.persist.success(t)},'
        b'error:e=>{let t;return t=e,l.v.persist.error(t)}},e)}'
    ),
}


def targets():
    for name in FACTORY:
        yield name, os.path.join(JS_APP, name.replace("/", os.sep))


def read(path):
    with open(path, "rb") as f:
        return f.read()


def write(path, data):
    with open(path, "wb") as f:
        f.write(data)


def status_of(path):
    if not os.path.exists(path):
        return "missing"
    d = read(path)
    if MARKER in d:
        return "patched"
    if d.count(A1_OLD) == 1 and d.count(A3_OLD) == 1:
        return "clean"
    return "unknown(版本不匹配)"


def cmd_status():
    print("js_app:", JS_APP)
    bad = 0
    for name, path in targets():
        st = status_of(path)
        print("  %-28s %s" % (name, st))
        if st in ("missing", "unknown(版本不匹配)"):
            bad += 1
    if os.path.isdir(JS_APP):
        print("\n落盘通道: console -> logs/native/doubao-YYYYMMDD.log")
        print("标记事件: ws_ping_timeout / ws_ping_recovered / ws_connection_session")
    return 1 if bad else 0


def cmd_restore():
    n = 0
    for name, path in targets():
        bak = path + ".wskbak"
        if os.path.exists(bak):
            shutil.copy2(bak, path)
            print("  restored %-28s <- %s" % (name, os.path.basename(bak)))
            n += 1
        else:
            print("  skip     %-28s (无备份)" % name)
    print("\n已还原 %d 个文件，重启豆包生效。" % n)
    return 0 if n else 1


def apply_one(name, path):
    if not os.path.exists(path):
        print("  %-28s MISSING" % name)
        return False

    d = read(path)
    if MARKER in d:
        print("  %-28s already patched" % name)
        return True

    factory_old = FACTORY[name]
    factory_new = factory_old.replace(b".persist.", b".console.")

    steps = [
        ("ping-success-reset", A1_OLD, A1_NEW),
        ("reconnect-reset", A2_OLD, A2_NEW),
        ("ping-timeout-log", A3_OLD, A3_NEW),
        ("logger-console", factory_old, factory_new),
    ]

    # 先全部校验，再统一写入，避免半途失败留下坏文件
    for label, old, _new in steps:
        c = d.count(old)
        if c != 1:
            print("  %-28s FAILED  anchor '%s' matched %d times" % (name, label, c))
            return False

    bak = path + ".wskbak"
    if not os.path.exists(bak):
        shutil.copy2(path, bak)

    before = len(d)
    for _label, old, new in steps:
        d = d.replace(old, new, 1)
    write(path, d)

    print("  %-28s patched  %d -> %d bytes (+%d)" % (name, before, len(d), len(d) - before))
    return True


def main(argv):
    if "--status" in argv:
        return cmd_status()
    if "--restore" in argv:
        return cmd_restore()

    if not os.path.isdir(JS_APP):
        print("js_app 目录不存在:", JS_APP)
        return 1

    print("js_app:", JS_APP)
    ok = True
    for name, path in targets():
        ok = apply_one(name, path) and ok

    if ok:
        print("\n完成。重启豆包后生效（正在运行的进程读的是启动时的代码）。")
        print("验证: 让豆包跑一轮对话，然后")
        print('  grep -E "ws_ping_timeout|ws_ping_recovered|ws_connection_session" \\')
        print('    "$LOCALAPPDATA/doubao_cli/logs/native/doubao-$(date +%Y%m%d).log"')
        print("\n回滚: python ws_keepalive.py --restore")
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
