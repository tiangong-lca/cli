---
title: Source 接口设计
docType: guide
scope: repo
status: active
authoritative: false
owner: cli
language: zh-CN
---

# Source

入口：`tiangong-lca dataset source <action>`。Source 表示来源记录，包括文献或资料的引用信息、出版类型、描述、联系人和数字附件引用。记录以类型、标识和版本定位；来源记录与附件文件具有不同身份。

## 操作

| 动作 | Source 语义 |
| --- | --- |
| `get` / `list` / `search` / `versions` | 读取或查找来源记录及精确版本，搜索结果保留匹配依据。 |
| `contract` | 返回来源内容 schema、分类和可用规则及其版本。 |
| `validate` | 检查记录结构、引用和适用的业务规则，明确附件是否经过实际核验。 |
| `create` / `save` / `delete` | 创建新来源草稿、更新或删除已有草稿，遵循身份、权限、修订及引用约束。 |
| `diff` / `patch` | 比较来源内容或应用给定的本地修改。 |
| `list-references` | 列出当前内容的出向数据集引用，包含类型、ID、版本及出现位置；不逐一查询引用目标。 |
| `translations extract` / `translations apply` | 提取多语言字段或回填给定译文。 |
| `download-attachments` | 按精确版本下载当前账号可读的附件，返回本地文件清单。 |
| `upload-attachments` | 上传明确附件，返回传输回执和更新附件引用后的候选 Source 内容。 |

共同操作遵循 [Dataset](README.md) 和[数据处理](processing.md)。

## 附件下载

`download-attachments --id <source-uuid> --version <00.00.000> --output <目录> --json` 读取当前可见的精确 Source 版本。目录的父级必须已存在，目标本身必须不存在。命令不接受 `latest`、`--force`、自选存储桶或任意对象地址。

命令先核对所有 `referenceToDigitalFile` 引用，只接受 `../external_docs/<对象路径>`。对象路径可以含子目录。空段、点段、反斜杠、控制字符、百分号编码、查询串、片段、外部地址和重定向均会导致失败。没有附件时报告 `SOURCE_ATTACHMENTS_MISSING`。相同引用只下载一次，按首次出现顺序编号。文件名保留常见文档后缀，其余使用 `.bin`。

每个对象都使用读取 Source 的同一会话访问。所有文件完整写入后，命令一次性移入目标目录。读取失败、空文件或传输长度不符时清理临时文件。`data.files` 中每条记录包含 `source_uri`、本地绝对路径 `path`、`bytes`、`sha256` 和响应的 `content_type`。摘要由落盘字节计算，可用于后续复核。服务声明的媒体类型和本次下载摘要不能证明文件的来源真实性或送审时内容。

## 附件上传

`upload-attachments --input <request> --output <result>` 的输入包含文件路径、大小、内容摘要、目标存储范围和 Source 内待替换的引用位置。文件变化、引用位置不匹配或上传失败必须逐项报告。外部 URL 不自动下载、上传或重写。

上传与来源记录保存分别执行。上传成功后，由调用方将候选内容交给 `source create` 或 `source save`；命令不自动保存远程 Source。未成功项保留原引用，已上传项保留恢复身份，不通过自动删除附件模拟回滚。

Source 的数据集引用和附件地址分别处理。`list-references` 列出数据集引用，不探测或传输附件。引用字段通过直接编辑或通用 `patch` 修改，再独立 `save`；字段修改不负责文件传输，附件上传不修改其他数据集对 Source 的引用。文件可访问性以实际权限检查为准。

## 成功、失败与审核材料

创建或保存返回实际内容身份、状态及验证信息。记录存在不证明资料可信、足以支持某个结论或允许公开传播；这些判断由调用方和适用审核规则处理。

Source 可以独立提交审核，也可以作为 Process、Flow、Model 等审核包中的被审成员或参考材料。统一使用 `review submit` 和 `review resubmit`，通过请求中的 `type: source` 和精确内容身份选择对象。

默认 `includeRelated: true` 按业务依赖包含关联数据；设置为 `false` 时只审核所选 Source 或明确包内成员。来源记录和附件内容的身份分别绑定，附件上传不自动提交审核。范围解析、预览、重新提交和处理遵循 [Review 契约](../reviews.md)。

修改 Source 不改写已提交的审核包或材料身份。删除仅作用于允许删除的草稿，不级联删除附件或引用它的数据。

```bash
tiangong-lca dataset source get --id <source-id> --version <version> --json
tiangong-lca dataset source upload-attachments --input attachments.json --output uploaded-sources.json --json
tiangong-lca dataset source create --input source-create.json --json
tiangong-lca dataset source save --input source-save.json --json
tiangong-lca review submit --input source-review.json --json
tiangong-lca review resubmit --input source-resubmission.json --json
```
