# echo 用法

把调用体原样回显，用来确认回路连通。调用体是任意文本，可以是多行

## 写法

```text
<｜rcip_start｜>
<｜echo_start｜>
任意内容
<｜echo_end｜>
<｜rcip_end｜>
```

注意：
- 仅供测试，不会执行任何东西
- 回灌结果里 `text` 就是这段原文
