import type { z } from 'zod';

import type { DesignContext } from './core';
import { invokeDesignMethod } from './define';
import { DESIGN_METHODS } from './registry';

// 与 rikka-agentjs 的 CodeApiNamespace 结构兼容，不反向依赖 SDK

type JsonValue = null | boolean | number | string | JsonValue[] | { [key: string]: JsonValue };

export interface TermgridCodeApiMethod {
  description: string;
  inputSchema: z.ZodType;
  execute(args: unknown): Promise<JsonValue>;
}

export interface TermgridCodeApiNamespace {
  name: string;
  description?: string;
  methods?: Record<string, TermgridCodeApiMethod>;
  namespaces?: TermgridCodeApiNamespace[];
}

const ROOT_NAME = 'termgrid';

const DOMAIN_DESCRIPTIONS: Record<string, string> = {
  project: '项目',
  theme: '主题',
  canvas: '画布与预览',
  layer: '图层',
  cell: '单元格',
  component: '组件库',
  selection: '选择',
};

interface TreeNode {
  name: string;
  methods: Record<string, TermgridCodeApiMethod>;
  children: Map<string, TreeNode>;
}

const newNode = (name: string): TreeNode => ({
  name,
  methods: {},
  children: new Map(),
});

const toNamespace = (node: TreeNode, description?: string): TermgridCodeApiNamespace => {
  const methodCount = Object.keys(node.methods).length;
  const children = [...node.children.values()]
    .sort((left, right) => left.name.localeCompare(right.name))
    .map((child) => toNamespace(child, DOMAIN_DESCRIPTIONS[child.name]));
  return {
    name: node.name,
    ...(description ? { description } : {}),
    ...(methodCount > 0 ? { methods: node.methods } : {}),
    ...(children.length > 0 ? { namespaces: children } : {}),
  };
};

/** 由 registry 生成 termgrid 命名空间；方法全名与 DESIGN_METHODS 一一对应 */
export const createTermgridCodeApis = (ctx: DesignContext): TermgridCodeApiNamespace[] => {
  const root = newNode(ROOT_NAME);
  for (const method of DESIGN_METHODS) {
    const parts = method.path.split('.');
    let node = root;
    for (const part of parts.slice(0, -1)) {
      let child = node.children.get(part);
      if (!child) {
        child = newNode(part);
        node.children.set(part, child);
      }
      node = child;
    }
    node.methods[parts[parts.length - 1]] = {
      description: method.description,
      inputSchema: method.input,
      execute: async (args) => {
        const value = invokeDesignMethod(ctx, method, args);
        return value === undefined ? null : (value as JsonValue);
      },
    };
  }
  return [toNamespace(root, 'TermGrid 设计 API：项目、主题、画布、图层、单元格、组件与选择')];
};
