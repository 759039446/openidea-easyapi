# 配置

`.easy-api.yaml` 的中文说明。英文说明是 [configuration.md](configuration.md)。完整示例是 [examples/easy-api.yaml](../examples/easy-api.yaml)。

这个文件可以不写。0.2 的扁平键仍然有效。

## 优先级

1. 本次操作临时带上的值。
2. 项目 YAML 里写出的键。
3. IDE 项目设置。
4. IDE 全局设置。
5. 插件内置默认值。

写出的键算已配置，包括空字符串和等于默认值的情况。没写的键才算未配置。不会用「当前值是不是默认值」来猜测用户有没有配置过。

## 配置组

`profiles` 用来把一个仓库里的多套接口分到不同的 Apifox 或 YApi 项目。`platform` 是 `yapi` 或 `apifox`。`token-ref` 只能是清单里的 `apifox-token`、`yapi-token`、`apifox-admin`、`yapi-student`、`yapi-teacher`。不要把令牌明文写进这个文件。

`match` 里可以写 `modules`、`packages`、`paths`、`methods`。同一项里的多个模式是或，不同项之间是与。路径和包名支持 `**`。

上传到默认目标时，只命中一个配置组就用它。命中多个时看显式 `priority`，最高的胜出。优先级相同会问你，不会按 YAML 里的先后静默挑选。都没命中才用 `defaults.profile`。连默认配置组都没有时，会请你选择或先去配置。

显式选择 Upload to Apifox 或 Upload to YApi 时，只看对应平台的配置组。一批接口属于不同配置组时，先按组展示计划，确认后再分别上传。

`import-strategy` 的 `smart-merge`、`overwrite`、`create-only` 分别对应 Apifox 的 `AUTO_MERGE`、`OVERWRITE_EXISTING`、`KEEP_EXISTING`，以及 YApi 的 `good`、`merge`、`normal`。

`category.strategy` 可以是 `controller`（默认）、`package`、`module` 或 `path`。`strip-prefix` 去掉包前缀，`aliases` 替换目录名。结果写入 OpenAPI tag。平台不支持多级目录时，以导入器的扁平结果为准，预览里展示的是插件生成的 tag。`@api.group` 由解析器写成接口分组，它不是另一种 `category.strategy`。

## 规则

`rules.ignore` 可以按参数类型、参数注解、字段通配和路径忽略。`rules.types` 做 Java 类型到 schema 的映射。`rules.security.annotations` 把认证注解对应到 scheme。`rules.examples.fields` 给出字段示例。`response.wrappers` 用全限定名声明统一响应包装，只影响 Copy Response Data，不改 OpenAPI 里的完整响应。

旧键 `ignoreTypes`、`ignoreFields`、`ignoreOperations`、`typeMappings`、`headers`、`authAnnotations` 仍然有效。没有脚本引擎。

## 示例和 TypeScript

`examples.mode` 取 `default`、`example`、`random`、`minimal`。`seed` 让随机示例可重复。`max-depth` 截断递归类型。`minimal` 只保留已知必填字段，不会把 nullable 悄悄当成选填。

示例优先级：项目规则、`@api.example`、`@Schema(example)`、枚举和校验约束、字段名、基础占位值。`password`、`token`、`secret` 只用明显的虚构占位。

TypeScript 里，JSON 数字默认仍是 `number`，并提示超过 2^53 的精度风险。不会为了省事改成 `string`，除非类型映射明确要求。

## 服务器

`server`、`contextPath` 和控制器路径拼接时不会重复斜杠，也不会重复 context-path。路径参数保持 `{id}`，不猜测实参。

`placeholders`（别名 `properties`）用于替换映射路径中的 `${name}` / `${name:default}` 占位符。`constants` 用于在源码常量与已导入的内置第三方常量均未命中时提供路径常量兜底映射（`Owner.FIELD` 或全限定名匹配限定常量引用，裸字段名 `FIELD` 仅匹配未限定常量引用）。

项目根目录不存在 `.easy-api.yaml` 时，插件也会自动读取 JetBrains EasyYapi 的 `.easy.api.yml`（或 `.easy.api.yaml`）；两者并存时 `.easy-api.yaml` 优先，仅在缺失时用 `.easy.api.yml` 补齐 `yapi.server` 与 `yapi.token`（支持单个字符串或按模块名映射，如 `micro-services.aftersales-service.main`）。令牌仅随 YApi 表单发送，不会写入日志、通知或返回值。
