import { useEffect, useState, useSyncExternalStore } from 'react'

import Board from './components/Board'
import ChatSidebar from './components/ChatSidebar'
import { LEVELS } from './game/levels'
import { SokobanStore } from './game/store'
import type { Direction } from './game/types'

const KEY_DIRECTIONS: Record<string, Direction> = {
	arrowup: 'up',
	arrowdown: 'down',
	arrowleft: 'left',
	arrowright: 'right',
	w: 'up',
	s: 'down',
	a: 'left',
	d: 'right',
}

/** 焦点在输入类控件或输入法正在组合时，按键交给控件处理 */
function isTyping(event: KeyboardEvent): boolean {
	if (event.isComposing) return true
	const target = event.target
	return (
		target instanceof HTMLElement &&
		(target.isContentEditable || target.closest('input, textarea, select') !== null)
	)
}

export default function App() {
	const [store] = useState(() => new SokobanStore())
	const { levelIndex, level, game, canUndo } = useSyncExternalStore(
		store.subscribe,
		store.getSnapshot
	)

	useEffect(() => {
		const handleKeyDown = (event: KeyboardEvent) => {
			if (isTyping(event)) return
			if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'z') {
				event.preventDefault()
				store.undo()
				return
			}
			if (event.ctrlKey || event.metaKey || event.altKey) return
			if (event.key.toLowerCase() === 'r') {
				store.restart()
				return
			}

			const direction = KEY_DIRECTIONS[event.key.toLowerCase()]
			if (!direction) return
			event.preventDefault()
			store.move(direction)
		}

		window.addEventListener('keydown', handleKeyDown)
		return () => window.removeEventListener('keydown', handleKeyDown)
	}, [store])

	const isLast = levelIndex === LEVELS.length - 1

	return (
		<div className="layout">
			<main className="app">
				<header className="topbar">
					<div className="heading">
						<h1 className="title">推箱子</h1>
						<p className="level-label">
							第 {levelIndex + 1} 关 · {level.title}
						</p>
					</div>

					<div className="stats">
						<span>
							步数<b>{game.moves}</b>
						</span>
						<span>
							推动<b>{game.pushes}</b>
						</span>
					</div>
				</header>

				<div className="board-shell">
					<Board level={level} game={game} />
					{game.won && (
						<div className="win-layer">
							<div className="win-card">
								<p className="win-title">通关</p>
								<p className="win-detail">
									{game.moves} 步 · {game.pushes} 次推动
								</p>
								<button
									className="primary"
									onClick={() => store.loadLevel(isLast ? 0 : levelIndex + 1)}
								>
									{isLast ? '再玩一遍' : '下一关'}
								</button>
							</div>
						</div>
					)}
				</div>

				<div className="toolbar">
					<button onClick={() => store.undo()} disabled={!canUndo}>
						撤销
					</button>
					<button onClick={() => store.restart()}>重来</button>
					<span className="toolbar-gap" />
					<button onClick={() => store.loadLevel(levelIndex - 1)} disabled={levelIndex === 0}>
						上一关
					</button>
					<button onClick={() => store.loadLevel(levelIndex + 1)} disabled={isLast}>
						下一关
					</button>
				</div>

				<div className="level-picker" role="group" aria-label="选择关卡">
					{LEVELS.map((item, index) => (
						<button
							key={item.title}
							className={`level-chip${index === levelIndex ? ' active' : ''}`}
							onClick={() => store.loadLevel(index)}
							title={`第 ${index + 1} 关 · ${item.title}`}
						>
							{index + 1}
						</button>
					))}
				</div>

				<p className="hint">方向键 / WASD 移动 · Ctrl+Z 撤销 · R 重来</p>
			</main>

			<ChatSidebar store={store} />
		</div>
	)
}
