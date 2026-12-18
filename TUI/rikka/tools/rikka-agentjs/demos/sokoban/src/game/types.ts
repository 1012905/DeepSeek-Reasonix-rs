export interface Vec {
	x: number
	y: number
}

export type Tile = 'wall' | 'floor' | 'goal'

export interface RawLevel {
	title: string
	rows: string[]
}

export interface Level {
	title: string
	width: number
	height: number
	tiles: Tile[][]
	goals: Vec[]
	startPlayer: Vec
	startBoxes: Vec[]
}

export interface GameState {
	player: Vec
	boxes: Vec[]
	moves: number
	pushes: number
	won: boolean
}

export type Direction = 'up' | 'down' | 'left' | 'right'
