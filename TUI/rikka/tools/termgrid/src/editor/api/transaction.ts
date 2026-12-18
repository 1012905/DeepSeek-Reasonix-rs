import type { DesignHost } from './core';

/** 顶层程序执行工具：run_code 直接跑代码，run 跑已存的文件 */
export const PROGRAM_TOOLS = ['run_code', 'run'] as const;

export interface ProgramEvent {
  name: string;
  nested: boolean;
}

/** Agent 事件的最小接线面，由宿主把 agent.on 包成这三个订阅 */
export interface ProgramSubscriptions {
  onToolCall(listener: (event: ProgramEvent) => void): () => void;
  onToolResult(listener: (event: ProgramEvent) => void): () => void;
  onTurnEnd(listener: () => void): () => void;
}

const isProgramCall = (event: ProgramEvent) =>
  !event.nested && (PROGRAM_TOOLS as readonly string[]).includes(event.name);

/**
 * 一个程序 = 一步撤销
 *
 * 只认非嵌套的程序调用；turnend 兜底提交中止或异常留下的未闭合事务
 */
export const bindProgramTransaction = (
  host: DesignHost,
  subscriptions: ProgramSubscriptions,
): (() => void) => {
  // 只提交自己开启的事务，避免把用户未完成的手势一并入栈
  let programOpen = false;
  const offCall = subscriptions.onToolCall((event) => {
    if (!isProgramCall(event)) return;
    programOpen = true;
    host.begin();
  });
  const offResult = subscriptions.onToolResult((event) => {
    if (!isProgramCall(event)) return;
    // abort 时 agent 会给没执行到的调用补发 result（没有对应的 toolcall）
    if (!programOpen) return;
    programOpen = false;
    host.commit();
  });
  const offEnd = subscriptions.onTurnEnd(() => {
    if (!programOpen) return;
    programOpen = false;
    host.commit();
  });
  return () => {
    offCall();
    offResult();
    offEnd();
  };
};
