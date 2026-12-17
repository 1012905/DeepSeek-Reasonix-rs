#!/usr/bin/env node
// 本地代理网关：把一个上游挂到本机，并补齐 CORS

import http from 'node:http'
import https from 'node:https'

const HOP_BY_HOP = new Set([
	'connection',
	'keep-alive',
	'proxy-authenticate',
	'proxy-authorization',
	'te',
	'trailer',
	'transfer-encoding',
	'upgrade',
])

const DROP_REQUEST_HEADERS = new Set(['host', 'origin', 'referer', 'cookie', 'expect', ...HOP_BY_HOP])

const USAGE = `llm-gateway — 本地跨域代理网关

用法：
  node gateway.mjs --target <上游地址> [--port 8787] [--host 127.0.0.1]

参数：
  -t, --target  上游基地址
  -p, --port    本地端口，默认 8787；传 0 用随机端口
      --host    监听地址，默认 127.0.0.1
  -q, --quiet   不打印请求日志
  -h, --help    显示帮助`

function parseArgs(argv) {
	const opts = { target: '', host: '127.0.0.1', port: 8787, quiet: false, help: false }
	for (let i = 0; i < argv.length; i += 1) {
		const arg = argv[i]
		const eq = arg.indexOf('=')
		const flag = eq === -1 ? arg : arg.slice(0, eq)
		const inline = eq === -1 ? undefined : arg.slice(eq + 1)
		const value = () => {
			if (inline !== undefined) return inline
			i += 1
			if (i >= argv.length) throw new Error(`${flag} 缺少参数值`)
			return argv[i]
		}
		switch (flag) {
			case '-t':
			case '--target':
				opts.target = value()
				break
			case '-p':
			case '--port':
				opts.port = Number(value())
				break
			case '--host':
				opts.host = value()
				break
			case '-q':
			case '--quiet':
				opts.quiet = true
				break
			case '-h':
			case '--help':
				opts.help = true
				break
			default:
				throw new Error(`未知参数 ${arg}`)
		}
	}
	return opts
}

function applyCors(req, res) {
	res.setHeader('access-control-allow-origin', '*')
	res.setHeader('access-control-allow-methods', 'GET, HEAD, POST, PUT, PATCH, DELETE, OPTIONS')
	const requested = req.headers['access-control-request-headers']
	res.setHeader(
		'access-control-allow-headers',
		requested || 'authorization, content-type, x-api-key, x-requested-with'
	)
	res.setHeader('access-control-expose-headers', '*')
	res.setHeader('access-control-max-age', '86400')
	if (req.headers['access-control-request-private-network'] === 'true') {
		res.setHeader('access-control-allow-private-network', 'true')
	}
}

function sendError(req, res, status, message) {
	if (res.headersSent || res.destroyed) {
		res.destroy()
		return
	}
	applyCors(req, res)
	res.writeHead(status, { 'content-type': 'application/json; charset=utf-8' })
	res.end(JSON.stringify({ error: message }))
}

function main() {
	let opts
	try {
		opts = parseArgs(process.argv.slice(2))
	} catch (err) {
		process.stderr.write(`${err.message}\n\n${USAGE}\n`)
		process.exit(2)
	}
	if (opts.help) {
		process.stdout.write(`${USAGE}\n`)
		return
	}
	if (!opts.target) {
		process.stderr.write(`缺少 --target\n\n${USAGE}\n`)
		process.exit(2)
	}
	if (!Number.isInteger(opts.port) || opts.port < 0 || opts.port > 65535) {
		process.stderr.write(`端口不合法：${opts.port}\n`)
		process.exit(2)
	}

	let target
	try {
		target = new URL(opts.target)
	} catch {
		process.stderr.write(`上游地址不合法：${opts.target}\n`)
		process.exit(2)
	}
	if (target.protocol !== 'http:' && target.protocol !== 'https:') {
		process.stderr.write(`上游地址只支持 http/https：${opts.target}\n`)
		process.exit(2)
	}

	const basePath = target.pathname.replace(/\/+$/, '')
	const upstream = target.origin + basePath
	const transport = target.protocol === 'https:' ? https : http
	const startedAt = Date.now()

	const server = http.createServer((req, res) => {
		const started = process.hrtime.bigint()
		const log = (status) => {
			if (opts.quiet) return
			const ms = Number(process.hrtime.bigint() - started) / 1e6
			process.stdout.write(
				`${new Date().toTimeString().slice(0, 8)} ${req.method} ${req.url} ${status} ${ms.toFixed(0)}ms\n`
			)
		}

		if (req.method === 'GET' && req.url === '/_gateway/health') {
			applyCors(req, res)
			res.writeHead(200, { 'content-type': 'application/json; charset=utf-8' })
			res.end(
				JSON.stringify({
					ok: true,
					target: upstream,
					uptime: Math.round((Date.now() - startedAt) / 1000),
				})
			)
			log(200)
			return
		}

		if (req.method === 'OPTIONS' && req.headers['access-control-request-method']) {
			applyCors(req, res)
			res.writeHead(204)
			res.end()
			log(204)
			return
		}

		const suffix = req.url.startsWith('/') ? req.url : `/${req.url}`
		let upstreamUrl
		try {
			upstreamUrl = new URL(upstream + suffix)
			if (target.search) {
				for (const [key, value] of new URLSearchParams(target.search)) {
					if (!upstreamUrl.searchParams.has(key)) upstreamUrl.searchParams.append(key, value)
				}
			}
		} catch {
			sendError(req, res, 400, `无法构造上游地址：${suffix}`)
			log(400)
			return
		}

		const headers = {}
		for (const key of Object.keys(req.headers)) {
			if (DROP_REQUEST_HEADERS.has(key)) continue
			headers[key] = req.headers[key]
		}
		headers.host = target.host
		headers['accept-encoding'] = 'identity'

		const upstreamReq = transport.request(upstreamUrl, { method: req.method, headers })

		upstreamReq.on('response', (upstreamRes) => {
			for (const key of Object.keys(upstreamRes.headers)) {
				const value = upstreamRes.headers[key]
				if (value === undefined || HOP_BY_HOP.has(key) || key.startsWith('access-control-')) continue
				res.setHeader(key, value)
			}
			applyCors(req, res)
			res.writeHead(upstreamRes.statusCode ?? 502)
			res.flushHeaders()
			res.socket?.setNoDelay(true)
			upstreamRes.pipe(res)
			upstreamRes.on('end', () => log(upstreamRes.statusCode ?? 502))
			upstreamRes.on('error', () => res.destroy())
		})

		upstreamReq.on('error', (err) => {
			if (res.destroyed) return
			if (res.headersSent) {
				res.destroy()
				return
			}
			sendError(req, res, 502, `上游请求失败：${err.message}`)
			log(502)
		})

		res.on('close', () => {
			if (!res.writableEnded) upstreamReq.destroy()
		})
		req.on('error', () => upstreamReq.destroy())

		req.pipe(upstreamReq)
	})

	server.requestTimeout = 0
	server.timeout = 0
	server.headersTimeout = 60_000

	server.on('error', (err) => {
		if (err.code === 'EADDRINUSE') {
			process.stderr.write(`端口 ${opts.port} 已被占用，换一个 --port\n`)
		} else {
			process.stderr.write(`${err.stack || err.message}\n`)
		}
		process.exit(1)
	})

	server.listen(opts.port, opts.host, () => {
		const address = server.address()
		const port = typeof address === 'object' && address ? address.port : opts.port
		process.stdout.write(
			`llm-gateway 已启动\n  本地  http://${opts.host}:${port}\n  上游  ${upstream}\n  健康  http://${opts.host}:${port}/_gateway/health\n`
		)
	})

	for (const signal of ['SIGINT', 'SIGTERM']) {
		process.on(signal, () => {
			server.close()
			process.exit(0)
		})
	}
}

main()
