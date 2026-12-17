# 文件索引

```text
fs/
	Cargo.toml
	src/
		lib.rs	# 对外出口
		entry.rs	# 目录读取、排序、根入口、Stat 与隐藏属性
		path.rs	# ~ 展开与收缩、词法归一化、斜杠显示与相对路径
		git/
			mod.rs	# 对外出口与模块分工
			status.rs	# porcelain v2 解析、条目上限与改动分类
			repo.rs	# .git 发现、主 checkout、HEAD 分支
			catalog.rs	# 本地/远程分支与 worktree 清单
			branch.rs	# checkout 落地与复用 worktree
			worktree.rs	# 新建 worktree、派生分支与失败清理
			layout.rs	# worktree 目录布局、slug 与稳定 hash
			proc.rs	# git 子进程、超时杀进程与输出解码
			error.rs	# 失败分类
			tests.rs	# 真 git 的落地测试
	docs/
		INDEX.md
```
