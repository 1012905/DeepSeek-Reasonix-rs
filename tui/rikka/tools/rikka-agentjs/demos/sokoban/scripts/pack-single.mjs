import { readFileSync, readdirSync, writeFileSync } from 'node:fs'
import { dirname, join } from 'node:path'
import { fileURLToPath } from 'node:url'

const root = join(dirname(fileURLToPath(import.meta.url)), '..')
const distDir = join(root, 'dist')
const html = readFileSync(join(distDir, 'index.html'), 'utf8')
const assets = readdirSync(join(distDir, 'assets'))

const cssFile = assets.find((name) => name.endsWith('.css'))
const jsFile = assets.find((name) => name.endsWith('.js'))

let output = html

if (cssFile) {
  const css = readFileSync(join(distDir, 'assets', cssFile), 'utf8')
  output = output.replace(/<link rel="stylesheet"[^>]*>/, () => `<style>${css}</style>`)
}

if (jsFile) {
  const js = readFileSync(join(distDir, 'assets', jsFile), 'utf8')
  // 避免脚本内容里的 </script> 提前闭合标签
  const safeJs = js.replace(/<\/script>/g, () => '<\\/script>')
  output = output.replace(
    /<script type="module"[^>]*><\/script>/,
    () => `<script type="module">${safeJs}</script>`,
  )
}

const target = join(root, '推箱子.html')
writeFileSync(target, output, 'utf8')
console.log(`已生成单文件版本：${target}（${(output.length / 1024).toFixed(1)} KB）`)
