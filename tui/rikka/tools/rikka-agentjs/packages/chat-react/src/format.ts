/** 模型目录展示用的短格式 */

export function hostOf(baseURL: string): string {
	try {
		return new URL(baseURL).host
	} catch {
		return ''
	}
}

export function formatContextWindow(value: number | undefined): string {
	if (value === undefined || !Number.isFinite(value) || value <= 0) return ''
	if (value >= 1_000_000) return `${plain(value / 1_000_000)}M`
	if (value >= 1_000) return `${plain(value / 1_000)}K`
	return String(value)
}

function plain(value: number): string {
	return Number.isInteger(value) ? String(value) : value.toFixed(1).replace(/\.0$/, '')
}
