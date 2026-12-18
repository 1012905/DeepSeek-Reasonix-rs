import { LEVELS, parseLevel } from './levels'
import { type BlockReason, createInitialState, moveBox } from './logic'
import type { Direction, GameState, Level, Vec } from './types'

interface Session {
	game: GameState
	past: GameState[]
}

export interface SokobanSnapshot {
	levelIndex: number
	level: Level
	game: GameState
	canUndo: boolean
}

export interface GameAction {
	ok: boolean
	message: string
}

const BLOCK_MESSAGES: Record<BlockReason, string> = {
	wall: 'A wall blocks the way.',
	'box-wall': 'The box is blocked by a wall.',
	'box-box': 'Another box blocks the way.',
}

function formatCoord(pos: Vec): string {
	return `(${pos.x},${pos.y})`
}

export class SokobanStore {
	private levelIndex = 0
	private level: Level = parseLevel(LEVELS[0])
	private session: Session = { game: createInitialState(this.level), past: [] }
	private snapshot: SokobanSnapshot = this.createSnapshot()
	private readonly listeners = new Set<() => void>()

	subscribe = (listener: () => void): (() => void) => {
		this.listeners.add(listener)
		return () => {
			this.listeners.delete(listener)
		}
	}

	getSnapshot = (): SokobanSnapshot => this.snapshot

	move(direction: Direction): GameAction {
		const { game } = this.session
		if (game.won) {
			return { ok: false, message: `Level ${this.levelIndex + 1} is already solved.` }
		}

		const outcome = moveBox(this.level, game, direction)
		if (!outcome.ok) {
			return { ok: false, message: BLOCK_MESSAGES[outcome.reason] }
		}

		this.commit({ game: outcome.state, past: [...this.session.past, game] })
		return { ok: true, message: `Moved ${direction} one square.` }
	}

	undo(): GameAction {
		const past = this.session.past
		if (past.length === 0) {
			return { ok: false, message: 'Nothing to undo.' }
		}

		this.commit({ game: past[past.length - 1], past: past.slice(0, -1) })
		return { ok: true, message: 'Previous move undone.' }
	}

	restart(): GameAction {
		this.commit({ game: createInitialState(this.level), past: [] })
		return { ok: true, message: `Level ${this.levelIndex + 1} restarted.` }
	}

	loadLevel(index: number): GameAction {
		if (!Number.isInteger(index) || index < 0 || index >= LEVELS.length) {
			return { ok: false, message: `Level ${index + 1} does not exist.` }
		}

		this.levelIndex = index
		this.level = parseLevel(LEVELS[index])
		this.commit({ game: createInitialState(this.level), past: [] })
		return { ok: true, message: `Level ${index + 1} loaded.` }
	}

	describe(): string {
		const { game } = this.session
		return [
			'STATE',
			`Level ${this.levelIndex + 1}/${LEVELS.length} · Pushes ${game.pushes} · ${game.won ? 'Solved' : 'In Progress'}`,
			'<map>',
			this.renderBoard(),
			`Entity coordinates: ${this.describeEntities()}`,
			'</map>',
		].join('\n')
	}

	private describeEntities(): string {
		const { game } = this.session
		const goals = this.level.goals.map(formatCoord).join('')
		const boxes = game.boxes.map(formatCoord).join('')
		return `Goal${goals} Box${boxes} Player${formatCoord(game.player)}`
	}

	private createSnapshot(): SokobanSnapshot {
		return {
			levelIndex: this.levelIndex,
			level: this.level,
			game: this.session.game,
			canUndo: this.session.past.length > 0,
		}
	}

	private commit(next: Session): void {
		this.session = next
		this.snapshot = this.createSnapshot()
		for (const listener of this.listeners) {
			listener()
		}
	}

	private renderBoard(): string {
		const rows: string[] = []

		for (let y = 0; y < this.level.height; y += 1) {
			let line = ''
			for (let x = 0; x < this.level.width; x += 1) {
				const tile = this.level.tiles[y][x]
				const hasBox = this.session.game.boxes.some((box) => box.x === x && box.y === y)
				const hasPlayer = this.session.game.player.x === x && this.session.game.player.y === y

				if (hasBox) {
					line += tile === 'goal' ? '*' : '$'
				} else if (hasPlayer) {
					line += tile === 'goal' ? '+' : '@'
				} else if (tile === 'wall') {
					line += '#'
				} else if (tile === 'goal') {
					line += '.'
				} else {
					line += ' '
				}
			}
			rows.push(line)
		}

		return rows.join('\n')
	}
}
