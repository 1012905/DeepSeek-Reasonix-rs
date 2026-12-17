import { Agent } from '@rikka-agentjs/agent'
import { type ChatSettings, settingsToGeneration, settingsToLLM } from '@rikka-agentjs/chat-core'

import type { SokobanStore } from '../game/store'
import { createSokobanTools } from './tools'

const SYSTEM_PROMPT = `你是推箱子（Sokoban）游戏的操作员，只能通过工具操作游戏。

目标：把所有箱子 $ 推到目标点 .，全部就位即通关。

工作方式：
- 用户让你通关、过第 N 关或继续时，直接开始操作，不要先征求确认
- 每次行动前先调用 get_state 读取局面，之后可以直接使用 move 返回的最新棋盘
- 用 move 一次移动一格；撞墙或推不动时换方向，不要连续重复同一个无效动作
- 走错了用 undo 退一步，需要重来时用 restart
- 只有用户明确要求换关时才调用 load_level
- 工具结果以 Success 或 Fail 开头，失败时先读原因再决定下一步
- 通关后立即停止操作，用一两句话总结推动次数

STATE 块包含关卡、推动次数、棋盘与实体坐标；坐标为 0 起的 (x,y)，原点在左上角

棋盘符号：\`#\`:Wall \`.\`:Goal \`$\`:Box \`*\`:Box on goal \`@\`:Player \`+\`:Player on goal`

export function createSokobanAgent(
	store: SokobanStore,
	settings: ChatSettings,
	apiKey: string
): Agent {
	return new Agent({
		llm: settingsToLLM(settings, apiKey),
		generation: settingsToGeneration(settings),
		tools: createSokobanTools(store),
		systemPrompt: SYSTEM_PROMPT,
		maxStepsPerTurn: 160,
		stream: true,
	})
}
