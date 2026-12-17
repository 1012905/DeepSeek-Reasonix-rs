import { tool } from '@rikka-agentjs/agent'
import type { Tool } from '@rikka-agentjs/agent'
import * as z from 'zod/v4'

import { LEVELS } from '../game/levels'
import type { GameAction, SokobanStore } from '../game/store'

const directionSchema = z.enum(['up', 'down', 'left', 'right'])

function formatResult(result: GameAction, store: SokobanStore): string {
	return `${result.ok ? 'Success' : 'Fail'}: ${result.message}\n\n${store.describe()}`
}

export function createSokobanTools(store: SokobanStore): Record<string, Tool> {
	const getState = tool({
		description: '读取当前局面：关卡、推动次数、棋盘与实体坐标。每次行动前先调用它观察局面',
		inputSchema: z.object({}),
		readOnly: true,
		execute: async () => ({ content: store.describe() }),
	})

	const move = tool({
		description: '向指定方向移动一格；前方有箱子时会尝试把它推过去',
		inputSchema: z.object({ direction: directionSchema }),
		execute: async ({ direction }) => ({ content: formatResult(store.move(direction), store) }),
	})

	const undo = tool({
		description: '撤销上一步移动',
		inputSchema: z.object({}),
		execute: async () => ({ content: formatResult(store.undo(), store) }),
	})

	const restart = tool({
		description: '重开当前关，清空步数与撤销历史',
		inputSchema: z.object({}),
		execute: async () => ({ content: formatResult(store.restart(), store) }),
	})

	const loadLevel = tool({
		description: '载入指定关卡（1-5），会清空当前关卡的进度',
		inputSchema: z.object({ level: z.int().min(1).max(LEVELS.length) }),
		execute: async ({ level }) => ({ content: formatResult(store.loadLevel(level - 1), store) }),
	})

	return {
		get_state: getState,
		move,
		undo,
		restart,
		load_level: loadLevel,
	}
}
