import type { CSSProperties } from 'react'

import type { GameState, Level } from '../game/types'

interface BoardProps {
	level: Level
	game: GameState
}

export default function Board({ level, game }: BoardProps) {
	const cells = []

	for (let y = 0; y < level.height; y += 1) {
		for (let x = 0; x < level.width; x += 1) {
			const tile = level.tiles[y][x]
			const boxIndex = game.boxes.findIndex((box) => box.x === x && box.y === y)
			const boxOnGoal = boxIndex >= 0 && tile === 'goal'
			const hasPlayer = game.player.x === x && game.player.y === y

			cells.push(
				<div key={`${x}-${y}`} className={`tile ${tile}`}>
					<div className="slab" />
					{tile === 'goal' && <div className="goal-mark" />}
					{boxIndex >= 0 && <div className={`box${boxOnGoal ? ' done' : ''}`} />}
					{hasPlayer && <div className="player" />}
				</div>
			)
		}
	}

	return (
		<div
			className="board"
			style={{ '--cols': level.width, '--rows': level.height } as CSSProperties}
		>
			{cells}
		</div>
	)
}
