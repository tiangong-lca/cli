---
title: TianGong LCA CLI
docType: guide
scope: repo
status: active
authoritative: false
owner: cli
language: zh-CN
whenToUse:
  - installing the CLI or checking implemented capabilities
whenToUpdate:
  - when the documented scope or behavior changes
checkPaths:
  - README.md
  - src/commands/**
lastReviewedAt: 2027-01-03
lastReviewedCommit: 13514b96a7b341fa2156b84e4a44d368aa96d911
lastReviewedNote: 'Isolated Track B (feature/issue-674-rust-cli): decouple auth-identity-receipt subpath (B1) and add single-crate Rust CLI skeleton, rust-toolchain.toml, parity tests, and CI gate (B2).'
---

# TianGong LCA CLI

[天工 LCA 文档](https://docs.tiangong.earth/) | [天工 LCA 数据库](https://www.tiangong.earth/zh-CN/lca-database) | [TIDAS 数据系统](https://tidas.tiangong.earth/) | [天工 LCA 知识库](https://prism.tiangong.earth/)

为人和 AI 提供明确、原子化、可组合的 LCA 业务操作：发现数据、准备内容、执行操作并准确读取结果。AI 或调用方决定目标与操作顺序，CLI 负责执行和表达实际效果。

包名：`@tiangong-lca/cli`。命令：`tiangong-lca`。

## 当前状态

Model 准备与计算、运行时安装、Process 结果读取和 HTML 报告从 CLI 0.2.1 起提供。查看已安装版本和实际帮助：

```bash
tiangong-lca --version
tiangong-lca --help
tiangong-lca --help --json
```

| 范围 | 当前状态 |
| --- | --- |
| 环境与认证 | `doctor` 提供本地诊断及显式在线健康检查；Auth 返回统一上下文，并保留原始身份/会话回执。全局 `--offline` 开关在所有远端 HTTP/Supabase 请求前失败关闭（`CLI_OFFLINE_NETWORK_BLOCKED`，退出码 69，零网络调用）。`runtime` 保留独立运行协议。 |
| 本地背景库（`library`） | 无状态本地 SQLite（Node 24 内置 `node:sqlite`，双 FTS5 `unicode61` + `trigram` 与 1–2 字 CJK 回退）命令组：`library import`（调用 Rust `tidas import` 并写入 `library.sqlite` 与 `manifest.json`，记录许可与 `allowExport`）、`library search`、`library inspect`、`library export-lci`（按许可、LCI 聚合资格及完整已解析基本流/有限数值/单位身份失败关闭导出 `schemaVersion: 1, kind: "lci"` 背景输入，普通 UPR 须先由 `model_calculate` 求解）及 `library pull-tiangong`（拉取显式公开过程并按可用性解析公开 Flow/单位元数据，未解析流显式标记为 `Unresolved`，`--offline` 下失败关闭）。 |
| Dataset 查询与内容处理 | 八种对象按能力表提供类型入口；包含契约、精确读取、分页、引用清单、校验、离线 Source 引用比较（`dataset source compare`）、离线结构化清单诊断（`dataset process\|flow triage` 及 `validate --inventory-triage`）、离线基本流角色与方向冲突校验（`dataset process check-elementary-directions` 及 `validate --elementary-directions`）、Product/Waste Flow 与 Process 的内容绑定身份前检/裁决（`identity-preflight` / `identity-verdict`）及可编辑对象的本地处理。 |
| Dataset 写入与 Review | 适配现有业务服务：七类对象（`flow`/`process`/`model`/`source`/`contact`/`flowproperty`/`unitgroup`）支持分离的 `create`/`save` 与（除 `model` 外的）草稿 `delete`；`lciamethod` 保持只读；五类可审核对象支持关联审核提交、服务端能力发现（`review capabilities`）、对齐 Web `v6` 队列的只读列表（`review list --role ... --queue ...`）、审核闭包与审稿人脱敏负载查询（`review package` / `review workload`）、受修订号与待审状态保护的草稿保存（`review draft save`）以及保留兼容的 `review comment` / `review decide`。服务边界见下文。 |
| Model 结果生成 | `build-resulting-process` 为主命令，`aggregate` 为同实现别名；显式输入生成候选，不自动写入。 |
| Model 结果组 | `result-group` 在支持的服务上读取、计算并保存完整结果组，也可查询原保存操作。 |
| 专项与运行支撑 | 普通维护、Study、Release、runtime/PCR、分类维护与文件包工具保留各自契约。 |

## 安装与开始

使用 Node 24.19.0 或受支持的后续 Node 24 版本。当前支持的平台以[运行时契约](docs/agents/runtime-distribution-contract.md)为准。

```bash
pnpm add -g @tiangong-lca/cli
tiangong-lca --help
tiangong-lca auth login
tiangong-lca auth whoami --json
```

下列示例使用类型化 Dataset 接口。官方环境登录使用浏览器 OAuth：`auth login` 在等待回调前向 `stderr` 输出授权链接，支持 `--expect-email`、`--expect-user-id` 与 `--prompt-login`（向授权请求附加 `prompt=login` 与 `login_hint`），写入本地会话前校验已登录身份并在不匹配时快速失败（`AUTH_ACCOUNT_MISMATCH`），结果仅展示脱敏身份。短期令牌只能通过受支持的秘密环境边界注入，不写入命令参数。身份、权限和配置说明见[认证设计](docs/interfaces/identity.md)及安装版本的 `auth --help`。

## 能力组织

| 职责 | 命令方向 |
| --- | --- |
| 环境验证和运行排查 | `doctor`、`runtime`，运行支撑单独发现。 |
| 身份认证和账号管理 | `auth`，管理当前会话及身份核验。 |
| 数据查询和发现 | `dataset <type> get/list/search/versions/contract/list-references`，按类型能力开放。 |
| 数据业务操作 | Dataset 内容处理及独立写入、Review 审核、Release 数据产品发布。 |

最终接口按对象组织，完整范围见[目标设计](docs/interfaces/README.md)。表中的命令方向不是当前全部可执行命令清单。研究、生产计划和跨阶段任务编排由调用方负责。

## Dataset 使用示例

```bash
tiangong-lca dataset process get --help --json
tiangong-lca dataset process get --id <process-id> --version <version> --output process.json --json
tiangong-lca dataset process validate --input process.json --output validation.json --json
tiangong-lca dataset process admit --input ./processes --reference-documents flows.json --json
tiangong-lca dataset batch-apply --manifest ./ops.jsonl --concurrency 4 --checkpoint ./batch.checkpoint.json --json
```

`get` 必须显式选择精确版本或 `latest`，精确版本不存在时不回退。`--output` 保存完整内容，默认拒绝覆盖已有文件。未指定输出文件时 JSON 包含完整内容；人类输出只呈现摘要。

`validate` 接收单个规范对象内容，复用现有结构、业务、多语言和适用分配检查；显式 `--checks references` 执行现有远程精确引用准入校验；Process 与 Flow 还支持只读 `--inventory-triage`（直接消费 `@tiangong-lca/tidas-sdk` 的 `inventory_triage.v1` 诊断而不改变原有 schema/business 状态），以及独立入口 `dataset process|flow triage`（默认只读无写入，仅在显式 `--apply` 且全部 JSON-Pointer 前像原子验证通过后于本地候选副本上应用确定性修复提示，绝不远程保存）。离线 `dataset process admit` 零网络评估单个文件或目录的 schema、内容卫生、对照 `--reference-documents` 的 Flow 名称准入、批内重复 `(id, version)` 冲突及年度量，并在一份汇总报告中列出全部发现（准入失败时仍会写出 `--output` 报告并返回退出码 1）；显式传入 `--allow-unknown-annual` 时对 `annualSupplyOrProductionVolume: []` 启用 `process-metadata-unknown-annual.v1`（输出诚实的 `ruleVerification: false` 且不虚构数值），未传入时保持默认严格校验不变。单进程 `dataset batch-apply --manifest` 在保持连接复用的单一 Node 进程内按清单执行 `create`/`save`/`delete`，提供加锁的可恢复私有 checkpoint（跳过已完成项、阻断未知派发项及同目标后续操作，并按需刷新 OAuth 令牌）、普通对象 `save` 服务端 CAS 与 Model `save` 写前内容比对及原有 `json_tg` 元数据保留，以及可选 `--readback` 写后核验。报告区分实际检查与未覆盖的科学适用性和跨对象定量一致性。LCIA Method 仅支持契约和 schema 校验。

Flow 业务校验按声明的内部 ID 唯一定位参考属性，要求所有属性因子为有限正数、参考因子精确等于十进制 1。`create/save` 在派发前执行相同检查；校验只报告具体字段问题，不自动归一化或修改数据。详见 [Flow 约束](docs/interfaces/datasets/flows.md#业务约束)。

Unit Group 业务校验检查单位内部 ID 及参考单位的唯一定位。`contract` 返回可验证来源的公共规则定义；执行了哪些检查以 `validate` 的实际报告为准，未选择的层明确列入 `notChecked`。

Process 支持 `get --fields exchanges` 读取交换项投影，投影不构成可直接保存的完整内容。`statistics --group-by state,classification [--owner <id>] [--state <code>]` 汇总明确可见范围；默认最多扫描 10000 条，通过 `--max-rows` 调整。扫描不完整返回部分结果，完整分组使用 `--output` 获取。

过程背景查询支持显式公共范围，结果读取复用现有已发布 HDF5 服务。查询与结果读取示例：

```bash
tiangong-lca dataset process search --query electricity --scope public --state 100 --json
tiangong-lca dataset process results --id <process-id> --version <version> --json
tiangong-lca dataset process get-result --id <process-id> --version <version> --kind lci --output background.json --json
```

本地 Model 计算使用显式安装的原生引擎与 LCIA 方法缓存。从 [Worker Model runtime 发布页](https://github.com/tiangong-lca/worker/releases)下载与本机匹配的 `model-runtime-<platform>.tar.gz`，按同页 `SHA256SUMS` 校验后解压到 `model-runtime-package`。安装入口读取其中的 `manifest.json` 和 `runtime.tar.gz`，一并安装引擎、原生依赖和方法数据；本地计算无需登录、数据库或队列。

```bash
tiangong-lca dataset model prepare --input request.json --output input.json --json
tiangong-lca setup model-calculation --install ./model-runtime-package --json
tiangong-lca dataset model preflight --input input.json --static-cache ./lcia-cache --json
tiangong-lca dataset model calculate --file input.json --output-dir ./run-1 --json
tiangong-lca calculation result --dir ./run-1 --kind lcia --json
```

`dataset model preflight` 调用原生 `model_calculate --preflight`，在不创建 Run 目录的情况下返回可计算性状态（`ready`/`blocked`）、阻断项与各方法未匹配基本流统计；当模型受阻或调用失败时返回非零退出码。

无状态本地背景库命令组 `library` 示例：

```bash
tiangong-lca library import --input ./source.zip --library-dir ./lib --name my-lib --license CC-BY-4.0 --allow-export --json
tiangong-lca --offline library search --library-dir ./lib --query 电力 --location CN --json
tiangong-lca --offline library inspect --library-dir ./lib --process-id <process-id> --json
tiangong-lca --offline library export-lci --library-dir ./lib --process-id <process-id> --output ./background-lci.json --json
tiangong-lca library pull-tiangong --output-dir ./lib --process-id <process-id> --json
```

输入字段和预算见 [Model 计算契约](docs/interfaces/calculations.md#本地文件契约)。结果保存本次输入、数值轴、方法和数值诊断。某个 Flow 在所选 LCIA 方法中没有定义因子时，对该方法不产生贡献，这是正常的稀疏适用性，不作为因子缺口或分数不完整报告。方法文件损坏、输入缺失和结果读取不完整仍是错误。独立线上 Model 计算以实际服务能力为准，不因本地运行时发布而自动可用。

`calculation result --kind contributions` 可导出过程贡献，`calculation compare` 可比较口径一致的基准与情景 Run。详见[本地计算接口](docs/interfaces/calculations.md)。

研究报告以 JSON 为输入，生成可交互 HTML；中英文通过切换显示，PDF 使用浏览器打印导出：

```bash
tiangong-lca report render --input report.json --output report.html --json
```

结果发布身份和分页由 CLI 内部管理；调用方不提供 hash。完整 LCI 写入文件，终端只返回摘要。存在多个结果时用 `--result-id` 明确选择；读取不会触发计算。`--max-items` 调整本次读取预算，默认 100000。

普通 `--help` 返回可读文本，`--help --json` 返回完整的命令元数据、可复制示例、实际动作的机器契约、默认值与限制。对未知且非已退役的命令/动作，`nextActions` 给出确定性的最相近命令建议；以 `--json` 调用的活跃命令出错时会在 `stdout` 输出结构化 JSON 错误（已退役入口仍保持空 `stdout` 与 `UNKNOWN_COMMAND`）。新入口的 JSON 返回业务结果、完整性和上下文。下一步提示仅包含说明与可选命令，回复模板为安装包中的 Markdown 路径。大校验报告可通过 `--output` 保存；终端只显示有界摘要。缺少模板时仍保留真实业务结果。

安装包入口支持 macOS ARM64、Linux glibc x64/ARM64、Windows x64，要求明确选择与当前平台匹配的可信本地包。已有引擎也可通过 `--engine <executable> --static-cache <directory>` 配置；`setup model-calculation --check` 检查保存的环境。发布包覆盖上述四个平台；Linux 包要求 glibc 2.39 或更新版本。包内包含原生依赖、方法缓存与组件许可，同一发布提供对应源码和各平台验收记录。

## 环境与身份上下文

`doctor` 默认只读取本地配置与安装身份；`doctor --online` 增加对所选 Supabase Auth 的有界健康检查，不刷新会话、不核验账号，也不执行业务操作。其他服务连接和业务权限明确列为未检查。

Auth 的统一结果将原始身份或会话回执放在 `data.receipt`，区分本地观察与在线核验。`--output` 写出回执本体，保持现有身份回执公共解析器可接受的精确格式。退出只删除本地所选会话，不等于撤销远程授权。

```bash
tiangong-lca doctor --help --json
tiangong-lca doctor --online --timeout-ms 5000 --json
tiangong-lca auth status --json
tiangong-lca auth identity-receipt --expected-project-ref <project-ref> --expected-user-id <user-id> --output identity.json --json
```

## 下载 Source 附件

核对引用材料时，先确定 Source 的 UUID 和精确版本。用当前账号下载该版本直接引用的附件，指定一个尚不存在的目录。

```bash
tiangong-lca dataset source download-attachments --id <source-uuid> --version 01.00.000 --output ./attachments --json
```

账号需要同时拥有 Source 和每个附件的读取权限。命令只读取 `../external_docs/` 下的对象。全部成功后，`data.files` 列出原始引用、文件路径、字节数、SHA-256 和服务返回的媒体类型。外部链接、无权读取或传输不完整都会导致整批失败。详见 [Source 附件下载](docs/interfaces/datasets/sources.md#附件下载)。

## 现有业务服务边界

可写对象（`flow`、`process`、`model`、`source`、`contact`、`flowproperty`、`unitgroup`）的 `create` 不覆盖已有版本，`save` 不创建缺失对象；写入请求显式绑定账号、环境和请求身份，并在派发前执行 TIDAS schema、内容（含 Flow 参考属性与 Unit Group 内部单位/参考单位一致性）、多语言及精确引用准入。普通草稿保存（含 `flowproperty` 与 `unitgroup`）使用服务端内容比较（`expectedContent` -> `expectedJsonOrdered`），Model 使用现有事务接口；Model 保存与草稿删除的内容比较仅发生在 CLI 前检，结果明确披露此限制。`lciamethod` 保持只读。服务契约可证明的拒绝保留安全错误码、类别及原拒绝结果；相同请求不会重新派发。其余派发后未知结果保留原请求，禁止自动重放。

Review 本次适配已有业务语义：`submit` 只接受一个起始对象，`includeRelated` 默认且仅支持 `true`；关联范围由服务端业务规则决定。`resubmit` 引用已驳回审核及同一精确对象，返回实际受理结果，不宣称后端建立了轮次关系。`get/list` 查询当前记录，`materials` 获取当前可读对象；它们不是历史审核包快照。

用 `review opinions --id <review-id> --json` 读取可见意见。也可以用 `--type process --data-id <uuid> --data-version 01.00.000` 按精确数据版本查各次送审。结果保留提交校验和、意见状态和可复算的 JSON 摘要。作者读取已退回的 Process 意见，获授权的评审成员读取自己的意见，评审管理员读取可见评审下的全部意见。

送审响应丢失后，用原输入再次运行同一命令。CLI 只读找回该请求对应的审核 ID。查不到唯一结果时，状态保持 `unknown`。

`review comment` 保存审核者当前草稿，可能覆盖该草稿，不形成决定；`review decide` 记录当前审核者的通过或驳回决定，Process/Model 通过需要已有审核草稿。审核者分配和最终批准或驳回仍由现有管理员业务处理，当前 CLI 不提供这些独立动作。调用方查询实际状态后才能判断是否可修改或重新提交，不能将 decide 成功解释为审核单已结束。整包多起始对象、关闭关联、历史包、追加式独立意见及审核撤回属于后续目标设计，未开放的行为会明确拒绝。

环境、认证、目录发现与业务能力使用统一结果；旧入口的移除范围与替代方式见迁移对照；[服务能力对照](docs/analysis/cli-interface-comparison.md#现有业务服务与本次实施基线)记录实施基线，不把协议模拟描述为真实账号或部署验证。

## 保留接口

数据业务仅通过 `dataset <type> <action>` 和 `review <action>` 访问。原 `search/flow/process/lifecyclemodel/qa/publish` 及通用 Dataset 旧入口已移除，调用会返回 `UNKNOWN_COMMAND`，不会转接或执行。旧生产编排由调用方组合原子操作；下游升级在 Release 后独立进行，不作为移除入口的前置条件。

`dataset model aggregate` 是 `build-resulting-process` 的正式别名，继续保留。普通维护、Study、Release、runtime/PCR、分类维护及文件包工具保留独立契约；公共库接口与当前能力共用的规则、安全设施继续保留。已退役工作流的实现、专属测试和示例不进入当前安装包。具体清单及替代方式见[迁移对照](docs/analysis/cli-interface-comparison.md#旧入口处置与保留边界)。

LCA 计算使用 `tiangong-lca study --help`。登录后用 `study capabilities` 查询可用操作。核心流程使用 v2 创建计算项目、准备模型、冻结情景、提交运行并读取结果。写入响应丢失时，使用 `study request recover --intent-file <saved-file>` 恢复原请求。分析、报告、审核和导出使用对应的协议版本，详见 [Study 契约](docs/agents/study-cli-contract.md)。

## 开发与文档

```bash
pnpm lint
pnpm prepush:gate
```

仓库开发使用 `.nvmrc` 和 `package.json` 指定的 Node/pnpm，保持唯一根锁文件。详细验证要求见[验证契约](docs/agents/repo-validation.md)。

- [AGENTS](AGENTS.md)：开发入口、目录职责和约束。
- [架构](docs/agents/repo-architecture.md)：新旧代码边界和依赖方向。
- [接口设计](docs/interfaces/README.md)：最终能力和行为。
- [实施计划](docs/plans/cli-0.2.0-refactor-plan.md)：阶段范围与进度。
- [能力对照](docs/analysis/cli-interface-comparison.md)：旧能力与目标入口。

下游迁移在 CLI 正式 Release 后由调用方分别推进，其完成状态不作为 CLI 验收条件。

`lib` 按能力划分；Alias、Length×time、Flow-identity 专项修复流程不随包提供。按 Gate 3 Decision 3A (A3)，四个历史 npm TS 公共子路径（`./auth-identity-receipt`、`./command-spec`、`./runtime`、`./batch`）已从隔离分支 `package.json` `exports` 退役，CLI 内部与独立 Rust 二进制继续保持共享并发锁和零 Node 执行能力。

## Local research reports

`tiangong-lca report render --input report.json --output report.html --json` renders explicit research content into one offline HTML file with a branded cover, a results overview, an interactive Model viewer with linked exchange tables, optional contribution and sensitivity charts, bilingual presentation, and a print layout. Use its Print / Save as PDF button for browser PDF export. The CLI does not translate, calculate, discover providers or register a hosted Study. Only `title` is required; read `report render --help --json`, the [input contract](docs/interfaces/report.md) and [synthetic example](assets/report/example.json). Existing outputs require `--force`; input files remain protected.

Process 年度量验证支持有明确年度推导和精确参考单位证据的 Platform 展示形式，原始字段保持不变。离线使用 `dataset process validate --reference-documents references.json` 提供独立参考文档；保存 dry-run 使用当前账号可见的精确引用。支持的声明和限制见 [Process 年度量](docs/interfaces/datasets/processes.md#年度量与-platform-展示兼容)。
