import type { Usage } from '@rikka-agentjs/agent'

const FRAME_DELAY_MS = 24
const CHARS_PER_FRAME = 4
const encoder = new TextEncoder()

const REPLY_USAGE: Usage = {
  promptTokens: 960,
  completionTokens: 210,
  totalTokens: 1170,
}

interface DemoReply {
  reasoning: string
  text: string
}

function textOf(content: unknown): string {
  if (typeof content === 'string') return content
  if (!Array.isArray(content)) return ''
  const chunks: string[] = []
  for (const part of content as unknown[]) {
    if (part && typeof part === 'object' && 'text' in part && typeof part.text === 'string') {
      chunks.push(part.text)
    }
  }
  return chunks.join(' ')
}

function lastUserText(body: Record<string, unknown>): string {
  const messages = Array.isArray(body.messages) ? body.messages : []
  for (let index = messages.length - 1; index >= 0; index -= 1) {
    const message = messages[index] as Record<string, unknown> | undefined
    if (message?.role === 'user') return textOf(message.content)
  }
  return ''
}

function buildReply(prompt: string): DemoReply {
  const flat = prompt.replace(/\s+/g, ' ').trim()
  const quoted = flat.length > 24 ? `${flat.slice(0, 24)}…` : flat
  return {
    reasoning:
      '这是本地演示传输层：不访问网络，按帧推送思考与正文；点停止会直接结束这条流。',
    text: [
      quoted === '' ? '收到。' : `收到「${quoted}」。`,
      '',
      '这个页面只挂载了默认的 ChatPanel，头部、环境入口、消息流、输入区与设置入口都保持组件原样，没有额外定制。',
      '',
      '回复由本地演示模型生成，不会发出网络请求，所以不需要 API Key。想接真实模型，打开右上角「设置」，填接口地址、模型与密钥即可。',
      '',
      '还可以试试：',
      '· 点头部「环境」查看当前模型、工具、代码运行时与系统提示词',
      '· 悬停助手消息，点「复制」',
      '· 悬停用户消息，点「编辑」后重发',
      '· 回复过程中点「停止」',
    ].join('\n'),
  }
}

function usageBody(): Record<string, number> {
  return {
    prompt_tokens: REPLY_USAGE.promptTokens,
    completion_tokens: REPLY_USAGE.completionTokens,
    total_tokens: REPLY_USAGE.totalTokens,
  }
}

function frame(data: unknown): Uint8Array {
  const text = typeof data === 'string' ? data : JSON.stringify(data)
  return encoder.encode(`data: ${text}\n\n`)
}

function deltaFrames(field: 'content' | 'reasoning_content', text: string): Uint8Array[] {
  const frames: Uint8Array[] = []
  const chars = Array.from(text)
  for (let index = 0; index < chars.length; index += CHARS_PER_FRAME) {
    frames.push(
      frame({
        choices: [
          {
            index: 0,
            delta: { [field]: chars.slice(index, index + CHARS_PER_FRAME).join('') },
          },
        ],
      }),
    )
  }
  return frames
}

function streamResponse(reply: DemoReply, signal: AbortSignal | null | undefined): Response {
  const events = [
    ...deltaFrames('reasoning_content', reply.reasoning),
    ...deltaFrames('content', reply.text),
    frame({ choices: [{ index: 0, delta: {}, finish_reason: 'stop' }], usage: usageBody() }),
    frame('[DONE]'),
  ]

  let timer: ReturnType<typeof setInterval> | undefined
  let index = 0
  let closed = false

  const body = new ReadableStream<Uint8Array>({
    start(controller) {
      const stopTimer = () => {
        if (timer === undefined) return
        clearInterval(timer)
        timer = undefined
      }

      const finish = () => {
        if (closed) return
        closed = true
        stopTimer()
        controller.close()
      }

      if (signal?.aborted) {
        finish()
        return
      }
      signal?.addEventListener('abort', finish, { once: true })

      timer = setInterval(() => {
        if (signal?.aborted || index >= events.length) {
          finish()
          return
        }
        controller.enqueue(events[index])
        index += 1
      }, FRAME_DELAY_MS)
    },
    cancel() {
      closed = true
      if (timer !== undefined) clearInterval(timer)
      timer = undefined
    },
  })

  return new Response(body, {
    status: 200,
    headers: { 'Content-Type': 'text/event-stream' },
  })
}

function jsonResponse(reply: DemoReply): Response {
  return new Response(
    JSON.stringify({
      choices: [
        {
          finish_reason: 'stop',
          message: {
            role: 'assistant',
            content: reply.text,
            reasoning_content: reply.reasoning,
          },
        },
      ],
      usage: usageBody(),
    }),
    { status: 200, headers: { 'Content-Type': 'application/json' } },
  )
}

/** 演示传输：流式回 SSE，关闭流式后回普通 JSON */
export const demoFetch: typeof fetch = async (_input, init) => {
  let body: Record<string, unknown> = {}
  if (typeof init?.body === 'string') {
    try {
      body = JSON.parse(init.body) as Record<string, unknown>
    } catch {
      body = {}
    }
  }

  const reply = buildReply(lastUserText(body))
  return body.stream === true ? streamResponse(reply, init?.signal) : jsonResponse(reply)
}
