import { Agent, type StoredVirtualFile, type VirtualFileStorage } from '@rikka-agentjs/agent';
import { InlineCodeRuntime } from '@rikka-agentjs/code-runtime';
import { LLM } from '@rikka-agentjs/llms';
import { describe, expect, it } from 'vitest';

import { projectContext } from '../src/editor/ai/prompt';
import { createTermgridCodeApis } from '../src/editor/api/code-api';
import { createDesignContext } from '../src/editor/api/core';
import { bindProgramTransaction } from '../src/editor/api/transaction';
import { createTestDesignHost } from './designHost';
import { stubCanvasDocument } from './fakeCanvas';

stubCanvasDocument();

const PROGRAM = `const canvas = await termgrid.canvas.get()
await termgrid.layer.create({
  canvasId: canvas.id,
  specs: [{ type: 'shape', x: 1, y: 1, w: 8, h: 4 }],
})
await termgrid.canvas.preview({ canvasId: canvas.id, options: { image: true } })
inspect('ready')`;

const usage = { prompt_tokens: 1, completion_tokens: 1, total_tokens: 2 };

const toolReply = (code: string) => new Response(JSON.stringify({
  choices: [{
    finish_reason: 'tool_calls',
    message: {
      content: null,
      tool_calls: [{
        id: 'call_code',
        type: 'function',
        function: { name: 'run_code', arguments: JSON.stringify({ code, description: 'design' }) },
      }],
    },
  }],
  usage,
}), { status: 200, headers: { 'Content-Type': 'application/json' } });

const viewReply = (path: string) => new Response(JSON.stringify({
  choices: [{
    finish_reason: 'tool_calls',
    message: {
      content: null,
      tool_calls: [{
        id: 'call_view',
        type: 'function',
        function: { name: 'view_image', arguments: JSON.stringify({ path }) },
      }],
    },
  }],
  usage,
}), { status: 200, headers: { 'Content-Type': 'application/json' } });

const textReply = (text: string) => new Response(JSON.stringify({
  choices: [{ finish_reason: 'stop', message: { content: text } }],
  usage,
}), { status: 200, headers: { 'Content-Type': 'application/json' } });

const memoryStorage = () => {
  const files: Record<string, StoredVirtualFile> = {};
  const storage: VirtualFileStorage = {
    load: () => ({ ...files }),
    save: (next) => {
      for (const key of Object.keys(files)) delete files[key];
      Object.assign(files, next);
    },
  };
  return { files, storage };
};

describe('AI 设计链路', () => {
  it('一句话完成设计，事务一步回退，view_image 后下一次请求带图', async () => {
    const { files, storage } = memoryStorage();
    let agent: Agent | null = null;
    const host = createTestDesignHost({
      writeImage: async (input) => {
        const store = agent!.fileStore!;
        const written = await store.writeBinary('preview-1.png', input.base64, {
          mime: input.mime,
          width: input.width,
          height: input.height,
        });
        return { name: written.name, bytes: written.bytes };
      },
    });
    const bodies: Array<Record<string, any>> = [];
    const replies = [toolReply(PROGRAM), viewReply('preview-1.png'), textReply('done')];

    const llm = new LLM({
      baseURL: 'http://test.local/v1',
      model: 'test-model',
      capabilities: {
        tools: true,
        streaming: false,
        reasoning: false,
        namedToolChoice: true,
        contextWindow: 8192,
        vision: true,
      },
      customFetch: async (_url, init) => {
        bodies.push(JSON.parse(typeof init?.body === 'string' ? init.body : '{}'));
        const reply = replies.shift();
        if (!reply) throw new Error('Unexpected LLM request');
        return reply;
      },
    });

    agent = new Agent({
      llm,
      stream: false,
      presentation: 'code',
      codeRuntime: new InlineCodeRuntime(),
      codeApis: createTermgridCodeApis(createDesignContext(host)),
      files: { storage },
      systemPrompt: 'test',
      contexts: [{ label: 'project', provide: () => projectContext(host.state()) }],
      maxStepsPerTurn: 4,
    });
    const created = agent;

    bindProgramTransaction(host, {
      onToolCall: (listener) => created.on('toolcall', listener),
      onToolResult: (listener) => created.on('toolresult', listener),
      onTurnEnd: (listener) => created.on('turnend', listener),
    });

    const result = await created.send('画一个框');

    expect(result.message).toBe('done');
    expect(host.current().project.canvases[0].layers).toHaveLength(1);
    expect(host.pastCount()).toBe(1);
    expect(Object.keys(files)).toEqual(['preview-1.png']);

    // 图只在 view_image 之后的那次请求出现
    expect(bodies).toHaveLength(3);
    expect(JSON.stringify(bodies[1].messages)).not.toContain('base64');
    expect(JSON.stringify(bodies[2].messages)).toContain('data:image/png;base64,AAAA');
    expect(JSON.stringify(created.snapshot.messages)).not.toContain('base64');

    const step = created.trace.turns[0].steps[2];
    expect(step.request.visualContexts?.[0]).toMatchObject({
      label: 'preview-1.png',
      injected: true,
    });

    created.dispose();
  });

  it('成功调用自带函数名输出', async () => {
    const host = createTestDesignHost();
    const replies = [
      toolReply(`await termgrid.canvas.get()
await termgrid.layer.create({ canvasId: null, specs: [{ type: 'shape', x: 1, y: 1, w: 8, h: 4 }] })`),
      textReply('done'),
    ];
    const llm = new LLM({
      baseURL: 'http://test.local/v1',
      model: 'test-model',
      capabilities: {
        tools: true,
        streaming: false,
        reasoning: false,
        namedToolChoice: true,
        contextWindow: 8192,
        vision: false,
      },
      customFetch: async () => replies.shift() ?? textReply('done'),
    });

    const agent = new Agent({
      llm,
      stream: false,
      presentation: 'code',
      codeRuntime: new InlineCodeRuntime(),
      codeApis: createTermgridCodeApis(createDesignContext(host)),
      codeCallOutput: true,
      systemPrompt: 'test',
      maxStepsPerTurn: 2,
    });

    await agent.send('画一个框');

    const toolMessages = agent.snapshot.messages.filter((message) => message.role === 'tool');
    expect(toolMessages[0].content).toBe(
      'termgrid.canvas.get: ok\ntermgrid.layer.create: ok'
    );

    agent.dispose();
  });
});
