# 文件索引

docgen 是源码直读的 Markdown API 文档生成器：遍历 workspace 的模块树与公开面，按 cargo doc 的可达集合渲染模块页设计

```text
docgen/
	Cargo.lock
	Cargo.toml
	README.md
	example/	# 示例 workspace：库 + 二进制
	docs/
		INDEX.md
	src/
		main.rs	# 参数、根定位、遍历、写盘与 --check
		workspace.rs	# workspace 成员与 lib/bin 目标
		tree.rs	# 模块树：mod 声明、#[path]、可见性
		surface.rs	# 公开面投影：对齐 cargo doc 的可达集合
		item.rs	# 条目抽取：文档、签名与 impl
		render.rs	# 模块页与 Rust 骨架渲染
		nav.rs	# 模块文件与相对链接
		model.rs	# 数据模型
```
