# tui-docgen

从 Rust 源码直读生成 Markdown API 文档

## 用法

```powershell
cargo docgen                    # 当前 workspace → target/doc-md/，需在仓库根执行，别名里的 manifest 路径按当前目录解析
cargo docgen -p tui-ui          # 指定目标 package
cargo docgen --out docs/api     # 指定产物目录
cargo docgen --check            # 检查产物是否最新
cargo docgen --clean            # 写盘后清理多余的 .md
cargo docgen --root ../其他项目  # 指定 workspace 根，默认当前目录
```

## 产物

- 每个模块一个 `.md`，根模块是 `index.md`；全量生成时另有顶层 `index.md` 汇总全部目标
- 名为 `index` 的模块落在 `<模块>/index.md`，不与 crate 根页同名
- 模块页依次是标题、模块说明、子模块链接与重导出，条目收在一个 `rust` 骨架代码块里
- 条目按 struct、enum、union、trait、type、fn、const、static、macro 分组，组内按名字
- 每个条目前用 `// 源文件` 标来源；条目文档、字段与变体文档以 `///` 写进签名，其他属性保留
- impl 紧挨目标类型条目，关联常量与方法写进 `impl` 块；库的私有字段折叠成 `/* private fields */`，挂不上目标的 impl 排在模块末尾
- 重导出单独成段，具名重导出写作 `Name ← path`，glob 只写路径；只有模块之间保留相对链接，条目没有锚点

## 测试

```powershell
cargo test --manifest-path tools/docgen/Cargo.toml
```
