# 文件索引

tui-token 是零依赖的纯启发式 token 估算：单遍分段后按内容形态选规则，定点毫 token 累加

```text
token/
	Cargo.toml
	src/
		lib.rs	# 公开出口：Content 六形态、estimate/estimate_as/classify 与准确度边界
		cost.rs	# 定点毫 token 累加、饱和、四舍五入与非空下限
		detect.rs	# 内容识别：diff/JSON/Markdown/日志/代码依次判定，兜底散文
		scan.rs	# 字符分类、段扫描、ASCII 快路径与稠密串预识别
		rules/
			mod.rs	# 规则子模块声明
			prose.rs	# 通用文本：词与标识符、数字、空白与缩进、标点合并、CJK、emoji 与其他文字
			code.rs	# 代码：逐行扫描，字符串、行/块注释、预处理行、标识符与运算符
			json.rs	# JSON 结构扫描器：边校验边计价，畸形回落散文
			log.rs	# 日志：时间戳、级别前缀与堆栈行
			markdown.rs	# Markdown：围栏体交给代码规则，标题/列表/引用/表格/行内代码
			diff.rs	# 统一 diff：文件头、hunk 头与 +/- 行标记
			dense.rs	# 稠密原子：URL、路径、UUID、JWT、版本号、百分号转义、hex 与 base64
	tests/
		estimate.rs	# 基础估算：空串下限、ASCII 词、数字桶、空白缩进、CJK、emoji 与其他文字
		content.rs	# 六形态识别、自动与显式规则一致、分类型估算、稠密串与畸形输入
		robustness.rs	# ANSI/控制字符、长重复、脚本覆盖与随机 Unicode
		performance.rs	# 1 MiB 散文与混排文本的耗时断言
	docs/
		INDEX.md
```
