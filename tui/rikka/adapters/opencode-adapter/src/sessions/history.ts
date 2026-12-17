import type { OpenCodeClient } from "@opencode/client";

/// 恢复历史时每页的消息条数与页数上限：50 × 200 条，够长会话，也挡住异常翻页。
const MESSAGE_PAGE = 200;
const MAX_MESSAGE_PAGES = 50;

/// 完整消息表，按时间正序翻页。
/// `session.context` 给的是压缩后的模型上下文，拿它重建历史会把压缩前的对话整段丢掉。
export async function messageHistory(client: OpenCodeClient, sessionID: string): Promise<any[]> {
  const messages: any[] = [];
  let cursor: string | undefined;
  for (let page = 0; page < MAX_MESSAGE_PAGES; page += 1) {
    // `cursor` 里已经编码了分页方向，再带 `order` 会被服务端拒绝（Cursor cannot be combined with order）。
    const result = await client.message.list(
      cursor === undefined
        ? { sessionID, limit: MESSAGE_PAGE, order: "asc" }
        : { sessionID, limit: MESSAGE_PAGE, cursor },
    );
    messages.push(...result.data);
    const next = result.cursor?.next ?? undefined;
    if (next === undefined || next === cursor) break;
    cursor = next;
  }
  return messages;
}

/**
 * 把「分叉到 at 这一轮为止」翻成 opencode 的 fork 参数：
 * - `at` 之后还有用户消息 → `before` 那条，opencode 复制它之前的全部消息（含 at 这一轮）
 * - `at` 是最后一个用户消息 → 不带 `before`，opencode 按 through 复制到会话末尾
 * - `at` 不在用户消息里 → `undefined`，调用方按未知回合报错
 */
export async function forkBefore(
  client: OpenCodeClient,
  sessionID: string,
  at: string,
): Promise<{ before?: string } | undefined> {
  const users = (await messageHistory(client, sessionID))
    .filter((message) => message.type === "user")
    .map((message) => String(message.id));
  const index = users.indexOf(at);
  if (index < 0) return undefined;
  const next = users[index + 1];
  return next === undefined ? {} : { before: next };
}
