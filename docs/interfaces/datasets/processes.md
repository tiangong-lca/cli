---
title: Process 接口设计
docType: guide
scope: repo
status: active
authoritative: false
owner: cli
language: zh-CN
---

# Process

入口：`tiangong-lca dataset process <action>`。Process 包含过程说明、输入输出交换项、参考信息及领域数据。

## 操作

| 动作 | Process 语义 |
| --- | --- |
| `get` / `list` / `search` / `versions` | 读取或查找过程。`get --fields exchanges` 读取交换项投影。 |
| `contract` | 获取过程内容结构、方法资料和规则。 |
| `results` | 按精确 Process ID 与版本查询对应的已发布直接结果候选。 |
| `get-result` | 读取对应结果的 overview、完整 LCI 或 LCIA；有歧义时显式选择结果 ID。 |
| `statistics` | 在明确可见范围内按状态、分类等已声明维度汇总数量，返回范围、观察时间和扫描完整性。 |
| `validate` | 检查结构、交换项身份、参考项、引用及适用的业务规则；可选 `--inventory-triage` 附加来自 `@tiangong-lca/tidas-sdk` 的只读 `inventory_triage.v1` 诊断而不改变原有校验状态；可选 `--elementary-directions`（可配 `--elementary-direction-scope` 与 `--elementary-direction-bindings`）运行离线确定性基本流角色与单方向轴校验（`tiangong.cli.elementary-flow-direction.v1`）。 |
| `triage` | 严格本地运行 `@tiangong-lca/tidas-sdk` `inventory_triage.v1` 四态结构化清单诊断；默认只读不写入，显式 `--apply` 仅在全部 JSON-Pointer 前像原子验证通过后修改本地候选副本且绝不远程保存。 |
| `check-elementary-directions` | 严格离线只读校验多候选 Process 与冻结的 `editor` / `public_release` 范围清单中的基本流角色与跨版本 Flow UUID 单方向一致性（对齐 Worker 约束），保留原方向与符号，不声称发布引用闭包或替代调用方门禁；契约见 [elementary-flow-direction-contract.md](../../agents/elementary-flow-direction-contract.md)。 |
| `identity-preflight` / `identity-verdict` | 生成只读的内容绑定身份前检快照与人工 `distinct`/`reuse` 裁决回执，显式披露有界搜索范围（`completeCatalogueSearched: false`、`globalAbsenceProven: false`）；Process 仅接受人工裁决。 |
| `create` / `save` / `delete` | 创建新草稿、保存或删除已有草稿，禁止隐式创建或覆盖；`create` 可绑定 `identityPreflight`、`identityVerdict` 与 `--require-identity-verdict` 并在派发前核验漂移与复用阻断。 |
| `diff` / `patch` | 比较或修改明确内容，补丁定位到具体交换项或字段。 |
| `list-references` | 列出当前内容的出向数据集引用，包含类型、ID、版本及出现位置；不逐一查询引用目标。 |
| `translations extract` / `translations apply` | 提取多语言字段或回填给定译文。 |

共同操作遵循 [Dataset](README.md) 和[数据处理](processing.md)。交换项不建立独立远程保存入口：调用方直接编辑本地候选内容或应用通用补丁，再使用完整内容与前置修订保存 Process。

`get` 的对象摘要和 `list` 的各条记录包含服务返回的 `model_id`、`model_version`。字段为 null 表示实际存储的空值，字段缺失表示服务未提供可用值。关联列只表达持久化关系，结果角色和当前成员范围由关联 Model 的精确版本决定。

`statistics` 接收与列表一致的范围过滤和 `--group-by` 维度；只支持命令契约声明的分组。输入范围或扫描不完整时返回部分结果，不将统计覆盖率解释为数据质量或生产任务完成率。

支持 `--owner`、`--state`、`--scope visible|current-user` 和 `--group-by state,classification`；默认范围为当前权限可见的全部状态，默认按状态分组。结构化选择也可通过 `--input` 提供 `scope`、`owner`、`stateCodes`、`groupBy`、`maxRows`，与命令行范围参数互斥。`current-user` 在线核验账号，不能同时选择其他所有者。

`--max-rows` 默认 10000，范围为 1–100000。达到扫描上限、计数变化或跨页身份重复时报告部分观察结果及原因，不声称完成全量统计或一致快照。分类分组按实际分类层级和标识，缺失分类保留为 null。默认最多展示五个分组，完整分组通过 `--output` 写出。计数单位为范围内精确 ID 与版本的记录。

## 交换项与科学语义

`dataset process validate` 对未引用变量的交换项按十进制数值比较 `meanAmount` 和 `resultingAmount`。`0.306` 与 `3.06e-1` 可以通过。若计算用量为 `306.0`，则返回 `process_exchange_amount_conflict`、具体交换项的 `resultingAmount` 路径和两个原值。引用有效变量时允许两个值不同。

交换项身份只在所属 Process 内解释，同一 Flow 可被多个交换项引用。Flow 名称不能替代精确引用，数组位置不能替代稳定交换项身份。

数量、单位、方向、参考输出和分配具有业务含义。缺少事实或证据时返回可定位问题，不填入未经选择的默认科学数值。显式字段补丁可以表达调用方决定，命令不产生该决定。

结构合法、引用可解析、规则通过和物理合理性分别报告。质量平衡只在所选维度、单位、边界及参考证据足以支持时计算；运输功、能量等不能混入质量总量。不适用、未验证与数值不平衡分别表达，不以零替代未知值。

创建与保存检查身份、引用及服务端约束；保存额外核对已有草稿的并发状态。来源模型关联保留精确版本，不自动引用最新模型。保存过程成功不表示相关模型或计算结果已更新。

## 前景与背景计算角色

Study 根据用户资料建立前景 Process，并显式选用适合的背景 Process，流程见 [Study 总体设计](../study.md)。前景与背景是模型中的角色，不要求增加两种数据集类型。

线上背景选择状态 100 的 Process，并通过独立结果服务读取该精确版本对应的聚合 LCI；不按 `LCI result` 字段筛选，也不把 `get --fields exchanges` 当作聚合结果读取。结果须具备参考产品、单位与数量基准、资源和排放清单、来源及覆盖边界；仅有 LCIA 分数的结果不在该消费范围。固定 Process、结果、发布及产物身份后，按聚合后清单使用，不重复施加已完成的分配，不自动展开其原始组成过程。原始过程的追溯引用与计算依赖分别表达，具体规则见[背景过程与显式连接](../study.md#背景过程与显式连接)。

可搜索、可读和可参与计算分别验证。允许读取并消费背景清单不自动授予修改、删除或再次发布原结果的权限。目标消费规则不改变既有已发布接口的权限，相关实现须由所属服务同步交付。

## 已发布结果读取

`results --id <process-id> --version <version>` 返回当前可读的直接结果候选；没有结果返回空集合。`get-result` 使用相同过程选择，默认读取 `--kind overview`；仅有一个候选时直接读取，存在多个候选时通过 `--result-id` 明确选择。

`--kind lci --output <file>` 自动读取完整清单；`--kind lcia` 读取影响指标。LCI 必须指定文件输出，stdout 保留身份及数量摘要；`--max-items` 默认 100000，可设为 1–2000000，超出预算明确拒绝，不输出伪完整清单。文件默认不可覆盖，显式 `--force` 才可替换。

调用方不提供发布 ID、运行版本或 hash。适配层按服务契约绑定分页；遇到服务明确报告的发布或运行变化，可丢弃未完成读取并最多从头重新读取一次。结果未就绪、无权限或没有所需层明确报告，不触发计算或数据保存。

## 审核

Process 支持独立审核，也可作为多对象审核包的成员。统一使用 `review submit` 和 `review resubmit`，通过请求中的 `type: process` 和精确内容身份选择对象。

默认 `includeRelated: true` 包含关联数据；设置为 `false` 时只审核所选对象或明确包内成员。默认按业务依赖纳入所需 Flow、Source、Contact 等数据，区分本次被审成员与已有通过结论的精确参考材料。

提交、预览、内容固定、重新提交与审核处理遵循 [Review 契约](../reviews.md)。Dataset 保存不自动提交审核，也不改变已提交的审核包。

## 示例

```bash
tiangong-lca dataset process get --id <process-id> --version <version> --output process.json --json
tiangong-lca dataset process validate --input candidate-process.json --checks schema,references,business --json
tiangong-lca dataset process create --input process-create.json --json
tiangong-lca dataset process save --input process-save.json --json
tiangong-lca review submit --input process-review.json --json
tiangong-lca review resubmit --input process-resubmission.json --json
```

远程引用检查需要认证或明确的本地引用证据。审核进度与处理通过 [Review](../reviews.md) 完成。

## 年度量与 Platform 展示兼容

Process 业务验证保留 `annualSupplyOrProductionVolume` 的原始多语言内容。显式年度量（如 `1000 kg/year`、`1000 kg/年`）继续支持；数量须为有限正数且各语言一致。结构检查通过不等于年度依据充分。

显式年量的单位按下表核对。仅将同一行的写法识别为相同单位，不改变数值、倍率、单位大小写、原始文本或候选摘要。未列入的简单单位符号按原样比较。不同倍率的单位即使能换算，也必须单独核对原始数量。

| 单位                       | 同倍率写法                                                   |
| -------------------------- | ------------------------------------------------------------ |
| `t`                        | `tonne`、`tonnes`、`metric tonne`、`metric tonnes`、吨、公吨 |
| `kg`                       | `kilogram`、`kilograms`、千克、公斤                          |
| `m3`                       | `m³`、立方米                                                 |
| `kWh`、`MWh`、`GWh`、`TWh` | 分别对应千瓦时、兆瓦时、吉瓦时、太瓦时                       |
| `Mio.vkm`                  | 百万车辆公里。保留百万倍率，不与 `vkm` 或客公里合并          |

`ton` 和 `tons` 不作为公吨的别名。百万车辆公里的用法可核对[交通统计单位表](https://pxweb.stat.si/SiStatData/pxweb/en/Data/-/2282015S.px)和[交通生命周期清单缩写表](https://treeze.ch/fileadmin/user_upload/downloads/Publications/Case_Studies/Mobility/544-LCI-Rail-Transport-Services-v2.0.pdf#page=3)。单位名一致不能证明来源给出的年度量真实或代表同一统计口径。

允许在完整显式年量后追加一组半角或全角括号，括号内仅可写同单位的已知标签，可带年度后缀。例如 `3e5 t/year` 与 `300000 t/year（吨/年）` 一致。`3e5 t/year（千克/年）` 触发 `annual_volume_unit_conflict`。出现不支持的年度说明、括号不完整、混入其他数量或单位注释无法识别时，返回 `annual_volume_format_unsupported`，不能视作已核验或不适用。数值冲突继续返回 `annual_volume_quantity_conflict`。未提供年度字段的记录仍按原必填规则判断。

任一语言的完整内容为 `9999 missing-data-sentinel/year` 或 `9999 缺失数据占位值/年` 时，按年度量缺失处理。首尾空白和数值与标记之间的连续空白不改变判定。`9999 kg/year` 等有实际单位的数量仍按正常规则校验。离线准入的 `--allow-unknown-annual` 仅适用于显式空数组 `[]`，保留 `ruleVerification: false`。

Platform 的“数值＋参考单位及功能单位描述”和“数值＋功能单位描述”可通过同一业务验证。此兼容路径要求唯一的定量参考交换项、精确版本的 Flow → FlowProperty → UnitGroup 单位链、匹配的本地化描述，以及稳定方法学中的可确定核验的年度推导。它不从参考交换量推测实际年产量，不自动补年度标记或重写正文。

当前支持的回退限定为 Unit process、Product/Waste 参考流、实际年产量未知、仅本数据集适用的每年一个参考批次。每种年度字段语言都须有对应的 `dataTreatmentAndExtrapolationsPrinciples`。以下完整声明是受支持的中英文表达（数值与单位按实际证据填写）：

```text
For this dataset only, annual quantity is 1000 kg/year, assuming one reference batch per year (1000 kg per batch); actual annual production is unknown.
```

```text
仅适用于本数据集：年度量为1000 kg/年，假设每年一个参考批次（每批1000 kg）；实际年产量未知。
```

完整声明同时约束年度量、批次数量、单位、周期和适用范围。两处数量必须与当前定量参考批次一致，单位必须与精确单位链一致；它只是显式建模假设，不是实测年产量或科学审核结论。CLI 不用关键词匹配任意叙述来推断结论。其他推导方式、否定或误导语句、缺失语言、数值冲突及不完整历史记录不能获得兼容通过。调用方必须先核实依据，不应为通过验证而机械替换原方法学。

离线验证可显式提供独立参考文档文件，其结构为 `{"documents": [完整Flow, 完整FlowProperty, 完整UnitGroup]}`：

```bash
tiangong-lca dataset process validate --input process.json --reference-documents references.json --checks schema,business --json
```

参考文件只作为验证上下文，不写入 Process。缺少必需参考证据时结果为 `incomplete`，命令以非零状态退出。存在其他已确定的校验错误时仍为失败。启用 `--checks schema,business,references` 后，CLI 读取当前账号可见的精确引用链；同时提供本地证据时必须与这些读取一致。此检查不自动选择最新版本。

`dataset process save --dry-run` 和实际保存前检复用同一校验及当前精确参考读取；dry-run 不创建写入意图或发送变更。年度量结果中的 `annual_volume` 记录候选内容、单位链文档及方法学文本的绑定。其他 schema、分配、引用、账号、草稿状态、完整前像和读回要求仍独立生效。过去的通过报告不授予后续保存权限。
