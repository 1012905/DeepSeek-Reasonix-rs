import type { Direction, GameState, Level, Vec } from './types'

const STEP: Record<Direction, Vec> = {
	up: { x: 0, y: -1 },
	down: { x: 0, y: 1 },
	left: { x: -1, y: 0 },
	right: { x: 1, y: 0 },
}

export function samePos(a: Vec, b: Vec): boolean {
	return a.x === b.x && a.y === b.y
}

export function isWall(level: Level, pos: Vec): boolean {
	if (pos.y < 0 || pos.y >= level.height || pos.x < 0 || pos.x >= level.width) {
		return true
	}
	return level.tiles[pos.y][pos.x] === 'wall'
}

function boxIndexAt(boxes: Vec[], pos: Vec): number {
	return boxes.findIndex((box) => samePos(box, pos))
}

export function createInitialState(level: Level): GameState {
	return {
		player: { ...level.startPlayer },
		boxes: level.startBoxes.map((box) => ({ ...box })),
		moves: 0,
		pushes: 0,
		won: false,
	}
}

export function isSolved(level: Level, boxes: Vec[]): boolean {
	return level.goals.every((goal) => boxIndexAt(boxes, goal) >= 0)
}

export type BlockReason = 'wall' | 'box-wall' | 'box-box'

export type MoveOutcome = { ok: true; state: GameState } | { ok: false; reason: BlockReason }

/** 走一格或推一格；走不通时返回原因。 */
export function moveBox(level: Level, state: GameState, dir: Direction): MoveOutcome {
	const step = STEP[dir]
	const next = { x: state.player.x + step.x, y: state.player.y + step.y }
	if (isWall(level, next)) return { ok: false, reason: 'wall' }

	const index = boxIndexAt(state.boxes, next)
	if (index === -1) {
		return { ok: true, state: { ...state, player: next, moves: state.moves + 1 } }
	}

	const beyond = { x: next.x + step.x, y: next.y + step.y }
	if (isWall(level, beyond)) return { ok: false, reason: 'box-wall' }
	if (boxIndexAt(state.boxes, beyond) >= 0) return { ok: false, reason: 'box-box' }

	const boxes = state.boxes.map((box, i) => (i === index ? beyond : box))
	return {
		ok: true,
		state: {
			player: next,
			boxes,
			moves: state.moves + 1,
			pushes: state.pushes + 1,
			won: isSolved(level, boxes),
		},
	}
}
