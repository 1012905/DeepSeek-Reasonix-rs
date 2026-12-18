import type { Level, RawLevel, Tile } from './types'

/**
 * 地图符号：
 *   #  墙
 *   空格 地板
 *   .  目标点
 *   $  箱子
 *   @  玩家起点
 */
export const LEVELS: RawLevel[] = [
	{
		title: '起步',
		rows: ['########', '#      #', '#  $   #', '#  .@  #', '#      #', '########'],
	},
	{
		title: '并肩',
		rows: [
			'#########',
			'#       #',
			'#  . .  #',
			'#  $ $  #',
			'#   @   #',
			'#       #',
			'#########',
		],
	},
	{
		title: '三连',
		rows: [
			'##########',
			'#        #',
			'#  . . . #',
			'#        #',
			'#  $ $ $ #',
			'#   @    #',
			'#        #',
			'##########',
		],
	},
	{
		title: '绕行',
		rows: [
			'###########',
			'#  #####  #',
			'#      #  #',
			'#  $   #  #',
			'#  .   #  #',
			'#  $   #  #',
			'#  .   #  #',
			'#  $   #  #',
			'#  .   #  #',
			'#  @   #  #',
			'###########',
		],
	},
	{
		title: '四面',
		rows: [
			'###########',
			'#         #',
			'#  . . .  #',
			'#  $ $ $  #',
			'#    @    #',
			'#    .    #',
			'#    $    #',
			'#         #',
			'###########',
		],
	},
]

export function parseLevel(raw: RawLevel): Level {
	const height = raw.rows.length
	const width = raw.rows[0].length
	const tiles: Tile[][] = []
	const goals: { x: number; y: number }[] = []
	const startBoxes: { x: number; y: number }[] = []
	let startPlayer = { x: 0, y: 0 }

	for (let y = 0; y < height; y += 1) {
		const row = raw.rows[y]
		if (row.length !== width) {
			throw new Error(`关卡「${raw.title}」第 ${y + 1} 行宽度不一致`)
		}

		const line: Tile[] = []
		for (let x = 0; x < width; x += 1) {
			const char = row[x]
			switch (char) {
				case '#':
					line.push('wall')
					break
				case '.':
					line.push('goal')
					goals.push({ x, y })
					break
				case '$':
					line.push('floor')
					startBoxes.push({ x, y })
					break
				case '@':
					line.push('floor')
					startPlayer = { x, y }
					break
				default:
					line.push('floor')
			}
		}
		tiles.push(line)
	}

	if (startBoxes.length !== goals.length) {
		throw new Error(`关卡「${raw.title}」箱子与目标数量不一致`)
	}

	return { title: raw.title, width, height, tiles, goals, startPlayer, startBoxes }
}
