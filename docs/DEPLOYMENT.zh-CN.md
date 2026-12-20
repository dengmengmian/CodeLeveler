# CodeLeveler Server 容器部署

[English](DEPLOYMENT.md)

## 1. 范围与拓扑

CodeLeveler Server 以**单实例容器**为最小部署单元。标准镜像只运行已有的 `leveler` 主程序和 `leveler server` 子命令，每个容器拥有独立的 Runtime、`/workspace`、`LEVELER_HOME`（`/data`）、配置、凭据、SQLite 状态和 HTTP API。

横向扩展由外部部署系统完成：外部系统为每个实例启动独立容器，分配不同的 HTTP 地址/端口、API Token、持久卷、Provider 配置与凭据，并负责路由、调度和健康检查。CodeLeveler 不提供集群控制面、Worker Registry、Gateway、服务发现、集群调度器、自动扩缩容、分布式锁、跨节点任务迁移、集中用户管理/计费、Redis/Kafka/PostgreSQL 或 Kubernetes Operator。定时任务的外部业务系统可以通过 HTTP API 触发普通任务；容器内的常驻 `schedule` 派发默认关闭，详见[部署能力矩阵](DEPLOYMENT_CAPABILITY_MATRIX.zh-CN.md)。

## 2. 标准镜像

### 2.1 从已提交源码构建

标准镜像必须由**已提交且干净**的源码以 release 配置构建的 Linux `leveler` 二进制生成。镜像版本和 Git 提交通过 OCI 标签与二进制构建信息可追溯。

```sh
# 在 Linux 构建机上，工作区必须干净（git status 无改动）
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
COMMIT=$(git rev-parse --verify HEAD)
cargo build --release --locked -p leveler-cli
cp target/release/leveler ./leveler

docker build \
  --build-arg LEVELER_VERSION="$VERSION" \
  --build-arg LEVELER_COMMIT="$COMMIT" \
  -t codeleveler-server:"$VERSION-${COMMIT:0:12}" .
```

- `.dockerignore` 只允许 `Dockerfile` 和暂存的 `leveler` 进入构建上下文；源码、构建缓存、运行目录和密钥不会发送给 Docker daemon。
- Dockerfile 要求 `LEVELER_VERSION` 非空/非 `unknown`、`LEVELER_COMMIT` 为 40 位小写十六进制 Git 提交，并写入 `org.opencontainers.image.version` / `revision` 标签。
- 镜像内只有 `leveler` 主程序、shell/git/bubblewrap/curl/tini 等运行时依赖，不包含配置文件、Server Token、Provider 密钥、宿主 HOME、Docker socket 或浏览器/语言工具链。
- 验证可追溯性：

```sh
docker image inspect codeleveler-server:"$VERSION-${COMMIT:0:12}" \
  --format '{{.Id}} {{index .Config.Labels "org.opencontainers.image.version"}} {{index .Config.Labels "org.opencontainers.image.revision"}}'
docker run --rm --entrypoint /usr/local/bin/leveler codeleveler-server:"$VERSION-${COMMIT:0:12}" --version
```

`leveler --version` 必须显示同一版本与完整 Git 提交，且不带 dirty 标记。

### 2.2 进程、用户与信号

- 默认入口为 `/usr/bin/tini -- /usr/local/bin/leveler server --repo /workspace --config-dir /data/configs --listen 0.0.0.0:8080 --token-file /data/secrets/server-tokens.json`，`tini` 作为 PID 1 负责回收子进程并转发信号。
- 镜像声明 `STOPSIGNAL SIGTERM`。`docker stop` / Compose stop 将 SIGTERM 送到 PID 1，由 tini 转发给 `leveler server`，触发 drain-first 生命周期：`/readyz` 返回 503 且标记 draining，停止接受新工作，等待进行中的任务和待审批项在 grace 内结算，然后以 0 退出。grace 默认 25 秒，Compose 示例给出 `stop_grace_period: 45s`。
- 容器以非 root 用户 `10001:10001` 运行；Compose 示例额外使用 `cap_drop: [ALL]` 与 `no-new-privileges:true`。不要使用 `--privileged`、添加 `SYS_ADMIN` 或其它 capability 来绕过 sandbox 配置。
- 持久卷：`/data`（`LEVELER_HOME`：配置、token、会话 SQLite、运行状态、缓存/沙箱临时目录）与 `/workspace`（Git 工作区）。镜像声明 `VOLUME ["/data", "/workspace"]`。两个目录必须由运行用户 `10001:10001` 拥有并可写。

### 2.3 健康端点语义

| 端点 | 语义 | 使用方 |
| --- | --- | --- |
| `GET /healthz` | 存活检查：HTTP 进程可响应即返回 200 `{"status":"ok"}`；不代表恢复完成或可接单 | Docker `HEALTHCHECK`、进程存活探测 |
| `GET /readyz` | 就绪检查：监听、home 所有权、启动恢复、模型配置与未 draining 均为真时返回 200 `ready`；恢复未结算/未配置模型/draining 等返回 503 与 `checks` 明细 | Compose 健康检查、外部负载路由 |

不要用 `/healthz` 判断是否应路由新任务；draining 期间 `/healthz` 仍为 200，`/readyz` 为 503。

### 2.4 可选工具链镜像变体

标准镜像保持精简，不内置语言工具链或浏览器，也不会自动下载。需要完全在容器内编译/测试代码时，可显式构建派生变体：

```sh
docker build -f deploy/images/Dockerfile.toolchains \
  --build-arg BASE_IMAGE=codeleveler-server:local \
  -t codeleveler-server:toolchains deploy/images
```

该变体在标准镜像上增加 `build-essential` 与 `python3`，继承相同的非 root 用户、入口、卷、标签与安全要求，不包含浏览器。也可以由外部部署系统在镜像外提供工具链或挂载只读工具链卷；不要默认自动下载工具链。

### 2.5 Docker 运行时安全选项（Linux 必须）

Linux 容器内的受限/自动模式使用非特权 `bubblewrap`（bwrap）建立用户、挂载与 PID 命名空间，并使用 seccomp user-notification 守卫生成受保护路径的创建操作。Docker 默认配置会阻止这些操作：

- 默认 seccomp 仅在持有 `CAP_SYS_ADMIN` 时允许新的 namespace 标志（`clone`/`unshare` 等），导致非 root bwrap 报 `No permissions to create new namespace`；
- 默认 AppArmor 拒绝 `mount`，导致 `Failed to make / slave`；
- 默认的 `/proc` 掩码与只读挂载会让嵌套用户命名空间中的 `mount -t proc` 被内核拒绝（`Operation not permitted`）。

标准做法是使用仓库提供的**最小**配置，而不是 privileged：

```sh
# 每个宿主启动周期加载一次（需要宿主机启用 AppArmor）
sudo apparmor_parser -r -W deploy/security/leveler-apparmor
```

容器启动参数（Compose 示例已包含）：

```
--security-opt no-new-privileges:true
--security-opt apparmor=leveler-container
--security-opt seccomp=<仓库路径>/deploy/security/leveler-seccomp.json
--security-opt systempaths=unconfined
--cap-drop ALL
```

说明：

- `deploy/security/leveler-seccomp.json` 基于 Docker 默认 profile，只追加非特权 bwrap 所需的 namespace/挂载 syscall 与受保护路径 seccomp 监督器读取子进程内存的 `process_vm_readv`，未增加 capability。
- `deploy/security/leveler-apparmor` 允许容器内 `mount` / `umount` / `pivot_root` 与同 profile 进程间的 `ptrace` 读检查，保留默认 `/proc`、`/sys` 写拒绝；由于 `systempaths=unconfined` 会移除 Docker 默认 masked/readonly 路径，profile 显式拒绝这些路径（`/proc/kcore`、`/proc/keys`、`/proc/acpi`、`/sys/firmware` 等）。
- Compose 示例要求 **Compose v2 插件**：`systempaths=unconfined` 由 Compose 转换为空的 Docker mask 列表，且相对 seccomp 路径按 Compose 文件目录解析。Compose v1 不支持这些选项。
- 不要用 `--security-opt seccomp=unconfined` 或 `--privileged` 替代上述组合；前者会移除内核 syscall 过滤，后者会取消容器边界。
- 该组合已在 Ubuntu 24.04 运行时镜像（Linux x86_64 宿主，AppArmor 启用）上通过真实 sandbox 验收；其它内核/发行版/无 AppArmor 环境需自行完成同等验证后再用于生产。
- 若 server 进程找不到或无法启动 `bwrap`，非 Full 的 Agent 命令与受约束范围会明确返回 sandbox 策略/工具错误，不会自动降级为无沙箱直接执行。不要通过移除 sandbox 或提升权限绕过该失败。

## 3. 配置、凭据与 Token

`/data` 中的典型布局：

```
/data/config.toml                     Provider/模型配置（api_key_env，不写明文 key）
/data/secrets/server-tokens.json      HTTP API Token 文件（0600，10001:10001）
/data/configs/                        项目配置目录（--config-dir）
/data/run/                            Runtime 锁、socket、沙箱临时目录
/data/state/                          会话数据库、恢复与运行状态
/workspace/                           Git 工作区
```

- **Server 模式拒绝明文凭据**：`config.toml` 中 Provider 或 `[web.search]` 设置非空明文 `api_key` 时，`leveler server` 在启动阶段拒绝启动并返回错误（不打印密钥值），要求改用 `api_key_env`。这与本地 CLI/TUI 的配置兼容性保持独立；部署必须把真实密钥在容器启动时注入环境变量（Compose 示例使用 `DEEPSEEK_API_KEY`），不要写入镜像或 `/data/config.toml`。
- Token 文件格式与作用域沿用 Server Mode 契约：`read < write < admin`。示例中至少为每个实例生成独立的随机 token；`approve_always` / `approve_project` / trust 决策需要 `admin`，普通读写使用 `write`/`read`，不要给模型或工作区文件。
- Token 文件与 `/data/secrets/` 必须为 `0700` 目录、`0600` 文件并属于 `10001:10001`；`config.toml` 同样建议 `0600`。Server 不会把 Token 写入日志、事件或模型请求；受限 Agent 命令的 sandbox 会隐藏 `/data/secrets`、`/data/run/sockets`、hooks/permissions 与项目状态。
- HTTP API 是明文 HTTP，必须绑定私网/回环或置于终止 TLS 的入口网关之后，不提供内建 TLS。
- 禁止把宿主 `~/.leveler`、宿主 HOME、`/var/run/docker.sock` 或与实例无关的目录挂载进容器。

准备单实例目录示例：

```sh
mkdir -p run/single/data/secrets run/single/data/configs run/single/workspace
# 写入 run/single/data/config.toml（使用 api_key_env）
# 写入 run/single/data/secrets/server-tokens.json
sudo chown -R 10001:10001 run/single/data run/single/workspace
chmod 0700 run/single/data/secrets run/single/data/configs run/single/data
chmod 0600 run/single/data/secrets/server-tokens.json run/single/data/config.toml
git -C run/single/workspace init ...   # 以 10001 用户准备真实项目
```

## 4. 单实例 Docker Compose

```sh
export DEEPSEEK_API_KEY=...       # 真实 Provider 密钥，仅存在于宿主环境/进程环境
export LEVELER_IMAGE=codeleveler-server:1.0.30-<commit12>
export LEVELER_DATA_DIR="$PWD/run/single/data"
export LEVELER_WORKSPACE_DIR="$PWD/run/single/workspace"
docker compose -f deploy/compose/single-instance.yml up -d
```

示例默认把 HTTP 绑定到 `127.0.0.1:18080`，可通过 `LEVELER_BIND` / `LEVELER_PORT` 调整。启动后检查：

```sh
curl -fsS http://127.0.0.1:18080/readyz
docker compose -f deploy/compose/single-instance.yml ps
```

停止时使用 `docker compose ... stop`（或 `docker stop -t 45`）触发优雅 drain；强制 `docker kill -s KILL` 后同一持久卷重启的恢复契约见第 7 节。

## 5. 多实例部署

同一个标准镜像（或其工具链变体）启动任意数量互相独立的容器。实例之间没有共享数据库、注册表、锁、调度器或网络发现；外部系统选择实例并路由 HTTP 请求。`deploy/compose/multi-instance.yml` 给出 A/B/C 三个实例：

```sh
export LEVELER_IMAGE=codeleveler-server:1.0.30-<commit12>
export LEVELER_A_DATA_DIR=/srv/leveler/a/data
export LEVELER_A_WORKSPACE_DIR=/srv/leveler/a/workspace
export LEVELER_A_PROVIDER_KEY=...
# B、C 同理：各自独立的 data/workspace 目录、端口、Token 文件、Provider 密钥
docker compose -f deploy/compose/multi-instance.yml up -d
```

- **扩缩容**：增加实例 D 时复制一个 service 块（独立名称、端口、两个卷、Token、Provider 密钥），只启动新实例；不要重启 A/B/C，也不修改它们的运行状态。缩容时停止目标实例，等待 graceful drain 完成；其持久卷保留，任务不会被其它实例自动接管或重放。
- **独立恢复**：任一实例可单独停止、删除容器并用原持久卷重建启动；会话历史、工作区文件和 Git 状态随卷保留，其它实例不受影响。容器名/容器 ID 不是身份，持久卷和 Token 配置才是。
- **隔离负向约束**：
  - A 的 API Token 只能访问 A，不能访问 B/C/D；各实例的 Token 文件、端口与进程边界独立。
  - A 的 Session ID/附件不能在 B 上读取（跨实例请求返回未授权/未找到）。
  - 同一 `LEVELER_HOME`（同一 `/data` 卷）重复启动会被 home 独占锁拒绝，第二个进程非零退出，不接管原实例。
  - **不同 `LEVELER_HOME` 不代表隔离了共享的可写 Workspace。** 两个实例若挂载同一个可写 `/workspace`，它们会并发修改同一文件和 Git 元数据；这是**外部部署违规**，不是受支持的多实例配置。CodeLeveler 不构建跨节点文件锁或分布式锁。外部部署系统必须为每个实例分配独立工作区，或由它自己保证共享存储上不会并发写同一工作区。
- 多实例验收运行在单台 Linux 宿主上的多个容器（独立端口/卷/进程），不依赖也不声称跨节点强一致；跨宿主调度、故障迁移与路由属于外部系统职责。

## 6. 权限、安全与能力边界

- Server 保持既有 Permission V2 契约：默认新会话为 `assisted`（EffectAuto，写围栏按既定模型为 Unrestricted，但仍隐藏控制面/凭据目录并清理子进程环境）；需要工作区写保护的会话使用 `request_approval`（V2 LegacyAuto，工作区写围栏 + 受保护路径 fence）；`full_access` 与进程级 `--auto-approve` 默认关闭，只有显式部署开关才开启。通过审批的精确动作遵循既有契约，可能在提示中明确说明“批准后本次执行不受工作区写入围栏限制”。
- 容器安全配置不能替代上述权限模型；不要在容器中关闭 sandbox、跳过审批或默认切到 FullAccess。
- 完整能力状态（Runtime、Chat/Goal/Plan、Context Compaction、Memory、Tools、MCP、Skills、Sub-Agent、Permission、Provider/Model Switching、Execution Host/Background Task、Browser、Computer Use、Schedule、Session Recovery 等）和 Linux 容器实测结论见[部署能力矩阵](DEPLOYMENT_CAPABILITY_MATRIX.zh-CN.md)。未在该矩阵中标记为已验收的能力不得据其它平台结果推断为 Linux 容器可用。
- 定时任务：容器内 `schedule.resident_dispatch=false`，默认不启动常驻派发；Linux 无 OS 唤醒，Agent 调度还存在 unattended AutoApprove 与 Server 策略冲突；外部业务系统通过 HTTP 创建/提交普通任务是受支持的外部调度方式。

## 7. 持久化与恢复

- `/data` 与 `/workspace` 是唯一业务持久状态；容器重建后同一卷恢复会话历史、记忆/定时/项目状态与工作区文件。不要在容器运行期间删除卷或把卷共享给另一实例。
- Docker daemon 的 data-root 必须位于持久磁盘存储而非 tmpfs：容器/镜像元数据与 daemon 重启恢复依赖它，`/data` 与 `/workspace` bind mount 则独立持久化。部署方必须针对自己的磁盘环境验证宿主重启与存储故障恢复。
- SIGTERM 优雅关闭：先 drain，再在 grace 内等待任务与审批结算；退出码 0。
- SIGKILL/崩溃恢复：下次启动由既有 `prepare_daemon` 恢复流程处理；未完成且没有终态事实的任务投影为 `unknown`/非 `running`，**不会自动重放**未知外部副作用。已成功完成并持久化的结果不因重启重复执行。恢复确认（如 `/recovery/acknowledge`）与继续操作沿用 Server Mode API 契约。
- 备份/升级：停止实例并等待退出后对 `/data`（含 SQLite/WAL）与 `/workspace` 做一致性备份；升级时停止旧容器（优雅 drain），用新镜像启动相同卷；回滚同理使用旧镜像，不自动迁移或重放任务。

## 8. 故障排查

| 现象 | 检查 |
| --- | --- |
| 容器启动即退出并提示 `plaintext` / `api_key_env` | `config.toml` 含明文 `api_key`；删除明文配置并在环境变量注入密钥 |
| `readyz` 一直 503，`recovery` 未 settled | 查看 `/readyz` checks 与日志；等待恢复结算或确认卷完好、锁未被其它实例持有 |
| 启动报 home lock / `already owns this LEVELER_HOME` | 同一 `/data` 卷已有实例运行；每实例必须独立卷，不要并行启动两个进程 |
| Agent 命令报 `bwrap: ... No permissions to create new namespace` / `Failed to make / slave` / `Can't mount proc` | 未使用仓库的 seccomp + AppArmor + `systempaths=unconfined` 组合，或宿主 AppArmor profile 未加载；按 2.5 节检查，不要改为 privileged |
| Agent 命令报 `the Linux sandbox launcher bwrap is unavailable` | 在运行时镜像中安装 bubblewrap 或修正 server 的 `PATH`；非 Full Agent/受约束命令会 fail closed，不会无沙箱回退 |
| `docker compose` 报 `systempaths` / seccomp 路径错误 | 使用 Compose v2 插件；seccomp 文件默认相对 `deploy/compose` 指向 `deploy/security/leveler-seccomp.json` |
| 命令/文件工具读写被拒绝 | 检查会话权限模式与审批；受限模式下 `.git`、`AGENTS.md`、`.leveler/agents`、控制面路径按契约受保护；`request_approval` 中批准某动作可能在提示所述范围内放开该次执行 |
| `/v1/info` 401/403 | 检查 Authorization Bearer token 与 scopes；不要用 A 实例 token 访问 B |
| 需要构建/测试却没有编译器 | 标准镜像不含工具链；使用 2.4 节显式变体或在部署层提供工具链 |