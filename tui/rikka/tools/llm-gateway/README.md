# llm-gateway

本地代理网关：转发请求并补齐 CORS 响应

单文件、零依赖，Node 22+

## 用法

```bash
node tools/llm-gateway/gateway.mjs --target https://example.com
```

## 参数

| 参数 | 说明 |
| --- | --- |
| `-t, --target` | 上游基地址，必填，可带路径前缀和查询参数 |
| `-p, --port` | 本地端口，默认 8787，传 0 用随机端口 |
| `--host` | 监听地址，默认 127.0.0.1 |
| `-q, --quiet` | 不打印请求日志 |
| `-h, --help` | 显示帮助 |

## 行为

- `GET /_gateway/health` 返回网关状态、上游地址和运行时长
- 3xx 不跟随，原样返回给客户端

## 限制

- 不支持 WebSocket
- 上游必须是 HTTP/1.1
