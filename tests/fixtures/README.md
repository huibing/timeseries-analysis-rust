# 测试数据

- `uniform.mf4` / `multigroup.mf4` / `compressed.mf4` / `broken.mf4` / `garbage.mf4`
  与各个 CSV/TSV：与 TS 版共用的样例，覆盖多 group、压缩块、魔数伪装与各种退化输入。
- `*_330.mdf` / `header_300.mdf`：MDF3 样例，取自 MIT 许可的
  [`mdf3_parse`](https://github.com/huibing/mdf3_parse) 仓库的 `tests/fixtures/`。
  期望值由 asammdf 读回生成，覆盖 3.00 / 3.30、多 data group、记录 ID、位域、
  Motorola/Intel 混排、线性/表/公式转换与文本通道。生成脚本见该仓库的
  `tests/fixtures/generate_fixtures.py`。