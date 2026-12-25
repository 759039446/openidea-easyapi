# Configuration

English reference for `.easy-api.yaml`. The Chinese reference is [configuration.zh-CN.md](configuration.zh-CN.md). A working sample is [examples/easy-api.yaml](../examples/easy-api.yaml).

The file is optional. Flat keys from 0.2.x still apply.

## Precedence

1. The current action, when a command passes an override.
2. A key present in the project YAML.
3. IDE project settings.
4. IDE global settings.
5. The built-in default.

A key that is written counts as set, including an empty string and a value equal to the default. A key that is absent is unset. The plugin does not infer "the user configured this" by comparing the current value with the default.

## Profiles

```yaml
version: 1
defaults:
  profile: student
profiles:
  student:
    name: Student API
    platform: yapi          # yapi or apifox
    server: https://yapi.example.com
    token-ref: yapi-student # a secret name declared in plugin.toml
    priority: 1
    match:
      modules: [student-api]
      packages: [com.example.student.**]
      paths: [/student/**]
      methods: [GET, POST]
    category:
      strategy: package     # controller, package, module, or path
      strip-prefix: com.example.student
      aliases:
        dictionary: Dictionary
    import-strategy: smart-merge  # smart-merge, overwrite, create-only
```

Within one match list, any pattern is enough. Across `modules`, `packages`, `paths`, and `methods`, every list that is present must match. Ant-style `**` is accepted on paths and packages.

Upload to Default Target uses every profile. Upload to Apifox or Upload to YApi keeps only that platform. One match is used. Several matches use the highest explicit `priority`. A tie asks the user. No match uses `defaults.profile`. No default asks the user. Declaration order is not a tie break.

A batch that spans profiles is grouped, shown, and uploaded per group after confirmation.

`token-ref` must be one of `apifox-token`, `yapi-token`, `apifox-admin`, `yapi-student`, `yapi-teacher`. OpenIDEA cannot register another secret name at runtime. Do not put the token itself in this file.

`smart-merge` is Apifox `AUTO_MERGE` and YApi `good`. `overwrite` is Apifox `OVERWRITE_EXISTING` and YApi `merge`. `create-only` is Apifox `KEEP_EXISTING` and YApi `normal`.

`category.strategy` is `controller` (the default), `package`, `module`, or `path`. That string becomes the OpenAPI tag. Aliases rename a segment after `strip-prefix` is removed. A platform that has no nested folders flattens that tag. The preview shows the tag EasyApi generated, not a guessed remote folder id. Javadoc `@api.group` is applied by the parser as the operation group when it is present. It is not a separate category strategy.

## Rules

```yaml
rules:
  ignore:
    parameters:
      types:
        - com.example.auth.CurrentUser
      annotations:
        - com.example.auth.CurrentUser
    fields:
      - "**.serialVersionUID"
    endpoints:
      - /internal/**
  types:
    java.time.LocalDate:
      type: string
      format: date
  security:
    annotations:
      com.example.auth.RequireStudent:
        scheme: bearer
  examples:
    fields:
      username: alice
  response:
    wrappers:
      - type: com.example.common.ApiRes
        data-path: data
```

Older keys `ignoreTypes`, `ignoreFields`, `ignoreOperations`, `typeMappings`, `headers`, and `authAnnotations` still work.

Types and annotations are matched by fully qualified name when the source provides one. There is no script engine.

Marking a field optional against a real validation constraint produces a diagnostic. It does not silently drop the constraint.

## Examples and TypeScript

```yaml
examples:
  mode: example          # default, example, random, minimal
  collection-size: 2
  max-depth: 5
  include-nullable: true
  seed: 42
typescript:
  style: interface
  include-comments: true
  include-dependencies: true
  enum-style: union
```

Example priority: a project example, `@api.example`, `@Schema(example)`, enum and validation constraints, a name such as `email` or `phone`, then a typed placeholder. `example` and OpenAPI `default` are different fields. `password`, `token`, and `secret` get an obvious fake placeholder. Recursive types stop at `max-depth`. `random` with the same seed repeats. `minimal` keeps fields known to be required and does not treat nullable as optional-by-guess.

Long and decimal JSON numbers stay `number` in TypeScript, with a precision warning past 2^53. They are not rewritten to `string` unless a type mapping says so.

## Flat server settings

```yaml
info:
  title: Shop
  version: "1.0"
server: http://localhost:8080
contextPath: /shop
group: Users
placeholders:
  api.prefix: /api/v1
constants:
  ApiPaths.PREFIX: /v1
headers:
  - name: X-Tenant
    value: demo
apifox:
  projectId: "123"
  overwrite: AUTO_MERGE
yapi:
  server: https://yapi.example.com
  merge: good
```

`server` and `contextPath` are joined with the controller path without duplicating slashes. Path parameters stay as `{id}`.

`placeholders` (alias `properties`) substitutes Spring `${name}` and `${name:default}` in mapping paths. Unknown keys without a default stay in the path and produce a warning.

`constants` supplies fallback values for path constants (keyed by `Owner.FIELD`, fully qualified `pkg.Owner.FIELD`, or bare `FIELD` for unqualified constant references) when neither project source nor imported built-in constants define them.

EasyApi also reads JetBrains EasyYapi's `.easy.api.yml` (or `.easy.api.yaml`) when `.easy-api.yaml` is absent, or to fill missing `yapi.server` / `yapi.token` entries while keeping `.easy-api.yaml` higher priority. `yapi.token` accepts either a single token string or a module-to-token mapping (e.g. `micro-services.aftersales-service.main`); tokens are sent only in the YApi import form body and are never echoed in logs or notifications.
