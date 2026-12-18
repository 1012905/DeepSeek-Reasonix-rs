import type { z } from 'zod';
import type { DesignContext } from './core';
import { DesignError } from './core';

// registry 是唯一事实源：校验、方法说明与 code 声明都从这里生成

export interface DesignMethod {
  path: string;
  description: string;
  input: z.ZodType;
  execute: (ctx: DesignContext, input: unknown) => unknown;
}

export const defineMethod = <I, O>(
  path: string,
  description: string,
  input: z.ZodType<I>,
  execute: (ctx: DesignContext, input: I) => O,
): DesignMethod => ({
  path,
  description,
  input: input as z.ZodType,
  execute: execute as unknown as DesignMethod['execute'],
});

const describeIssue = (issue: z.ZodIssue): string => {
  const path = issue.path.map(String).join('.');
  return path ? `${path}: ${issue.message}` : issue.message;
};

export const invokeDesignMethod = (
  ctx: DesignContext,
  method: DesignMethod,
  raw: unknown,
): unknown => {
  const parsed = method.input.safeParse(raw ?? {});
  if (!parsed.success) {
    const issue = parsed.error.issues[0];
    throw new DesignError(
      'invalid-argument',
      issue ? describeIssue(issue) : '参数不合法',
    );
  }
  return method.execute(ctx, parsed.data);
};

export const indexMethods = (methods: DesignMethod[]): Map<string, DesignMethod> => {
  const map = new Map<string, DesignMethod>();
  for (const method of methods) {
    if (map.has(method.path)) throw new Error(`重复的 API 方法：${method.path}`);
    map.set(method.path, method);
  }
  return map;
};
